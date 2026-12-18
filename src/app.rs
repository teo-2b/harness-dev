//! The main window: project/thread sidebar, conversation, composer.

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::Utc;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{h_flex, v_flex, window_border, Icon, IconName, Sizable, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use uuid::Uuid;

use crate::harness::{self, AgentEvent, HarnessKind, RunningTurn, TurnRequest};
use crate::store::{title_from_prompt, Message, Store, Thread};
use crate::theme::{self, c, hsla, tint};
use crate::update::{self, Release};

enum UpdateState {
    Idle,
    Available(Release),
    Installing(Release),
    Ready(Release),
    /// The error, and the release to retry with (if any).
    Failed(String, Option<Release>),
}


pub struct HarnessApp {
    store: Store,
    selected_project: Option<Uuid>,
    selected_thread: Option<Uuid>,
    /// Harness + model used when the next message starts a new thread.
    draft_harness: HarnessKind,
    draft_model: Option<String>,
    installed: HashMap<HarnessKind, bool>,
    running: HashMap<Uuid, RunningTurn>,
    picker_open: bool,
    adding_project: bool,
    project_error: Option<String>,
    composer: Entity<TextareaState>,
    path_input: Entity<InputState>,
    scroll: ScrollHandle,
    update: UpdateState,
    _subscriptions: Vec<Subscription>,
}

impl HarnessApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_window_title("Harness");
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Ask the agent to build, fix or explain anything…")
        });
        let path_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("/path/to/project")
        });

        let subscriptions = vec![
            cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            }),
            cx.subscribe_in(&path_input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_project_path(window, cx);
                }
            }),
        ];

        let store = Store::load();
        let selected_project = store.projects.first().map(|p| p.id);
        let installed = HarnessKind::ALL.iter().map(|k| (*k, k.is_installed())).collect();
        let draft_harness = HarnessKind::ALL
            .into_iter()
            .find(|k| k.is_installed())
            .unwrap_or(HarnessKind::ClaudeCode);

        Self::schedule_update_checks(cx);

        Self {
            update: UpdateState::Idle,
            store,
            selected_project,
            selected_thread: None,
            draft_harness,
            draft_model: None,
            installed,
            running: HashMap::new(),
            picker_open: false,
            adding_project: false,
            project_error: None,
            composer,
            path_input,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    // ---------------------------------------------------------------- updates

    /// Check GitHub for a newer release now and every six hours.
    fn schedule_update_checks(cx: &mut Context<Self>) {
        if update::REPO.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| loop {
            let result = cx.background_executor().spawn(async { update::check() }).await;
            let keep_going = this
                .update(cx, |this, cx| {
                    if let Ok(Some(release)) = result {
                        if matches!(this.update, UpdateState::Idle | UpdateState::Failed(..)) {
                            this.update = UpdateState::Available(release);
                            cx.notify();
                        }
                    }
                })
                .is_ok();
            if !keep_going {
                break;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_secs(6 * 60 * 60))
                .await;
        })
        .detach();
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Available(release) = &self.update else { return };
        let release = release.clone();
        self.update = UpdateState::Installing(release.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let to_install = release.clone();
            let result = cx
                .background_executor()
                .spawn(async move { update::install(&to_install) })
                .await;
            this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(()) => UpdateState::Ready(release),
                    Err(err) => {
                        eprintln!("update: install failed: {err:#}");
                        UpdateState::Failed(format!("{err:#}"), Some(release))
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        // Stop running agents first so they don't outlive the window.
        for handle in self.running.values() {
            handle.cancel();
        }
        match update::relaunch() {
            Ok(()) => cx.quit(),
            Err(err) => {
                eprintln!("update: relaunch failed: {err:#}");
                self.update = UpdateState::Failed(format!("Restart failed: {err:#}"), None);
                cx.notify();
            }
        }
    }

    fn render_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, clickable, color) = match &self.update {
            UpdateState::Idle => return None,
            UpdateState::Available(r) => (format!("Update to {}", r.version), true, theme::SUCCESS),
            UpdateState::Installing(r) => (format!("Downloading {}…", r.version), false, theme::TEXT_MUTED),
            UpdateState::Ready(r) => (format!("Restart to use {}", r.version), true, theme::SUCCESS),
            UpdateState::Failed(..) => ("Update failed · retry".to_string(), true, theme::DANGER),
        };
        let tooltip_text = match &self.update {
            UpdateState::Failed(err, _) => Some(err.clone()),
            _ => None,
        };
        Some(
            h_flex()
                .id("update-pill")
                .mr_2()
                .h(px(22.))
                .px_2p5()
                .gap_1p5()
                .rounded_full()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(color))
                .bg(tint(color, 0x1c))
                .border_1()
                .border_color(tint(color, 0x40))
                .when(clickable, |d| d.cursor_pointer().hover(|d| d.bg(tint(color, 0x30))))
                .on_click(cx.listener(|this, _, _, cx| match this.update {
                    UpdateState::Available(_) => this.install_update(cx),
                    UpdateState::Ready(_) => this.restart_for_update(cx),
                    UpdateState::Failed(_, ref release) => {
                        match release.clone() {
                            Some(release) => {
                                this.update = UpdateState::Available(release);
                                this.install_update(cx);
                            }
                            None => this.update = UpdateState::Idle,
                        }
                        cx.notify();
                    }
                    _ => {}
                }))
                .when_some(tooltip_text, |d, text| {
                    d.tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                    })
                })
                .child(
                    Icon::new(if matches!(self.update, UpdateState::Failed(..)) {
                        IconName::CircleAlert
                    } else {
                        IconName::ArrowUp
                    })
                    .size_3(),
                )
                .child(label)
                .into_any_element(),
        )
    }

    // ---------------------------------------------------------------- actions

    fn current_harness(&self) -> (HarnessKind, Option<String>) {
        match self.selected_thread.and_then(|id| self.store.thread(id)) {
            Some(t) => (t.harness, t.model.clone()),
            None => (self.draft_harness, self.draft_model.clone()),
        }
    }

    fn set_harness(&mut self, kind: HarnessKind, model: Option<String>, cx: &mut Context<Self>) {
        match self.selected_thread.and_then(|id| self.store.thread_mut(id)) {
            Some(thread) => {
                if thread.harness != kind {
                    // A session id only makes sense to the harness that issued it.
                    thread.session_id = None;
                }
                thread.harness = kind;
                thread.model = model;
                self.store.save();
            }
            None => {
                self.draft_harness = kind;
                self.draft_model = model;
            }
        }
        self.picker_open = false;
        cx.notify();
    }

    fn new_thread(&mut self, project: Option<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = project {
            self.selected_project = Some(p);
        }
        self.selected_thread = None;
        self.picker_open = false;
        self.composer.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn select_thread(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.selected_thread = Some(id);
        self.selected_project = self.store.thread(id).map(|t| t.project_id);
        self.picker_open = false;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn toggle_project(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(p) = self.store.projects.iter_mut().find(|p| p.id == id) {
            p.expanded = !p.expanded;
        }
        self.store.save();
        cx.notify();
    }

    fn submit_project_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.path_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let path = expand_home(&raw);
        if !path.is_dir() {
            self.project_error = Some("This folder does not exist".into());
            cx.notify();
            return;
        }
        let path = path.canonicalize().unwrap_or(path);
        self.add_project(path, cx);
        self.path_input.update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn add_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let id = self.store.add_project(path);
        self.store.save();
        self.selected_project = Some(id);
        self.selected_thread = None;
        self.adding_project = false;
        self.project_error = None;
        cx.notify();
    }

    fn browse_for_project(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add project".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |this, cx| this.add_project(path, cx)).ok();
                }
            }
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.composer.read(cx).value().trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let Some(project) = self.selected_project.and_then(|id| self.store.project(id)).cloned()
        else {
            return;
        };
        if let Some(id) = self.selected_thread {
            if self.running.contains_key(&id) {
                return;
            }
        }

        let thread_id = match self.selected_thread {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                self.store.threads.push(Thread {
                    id,
                    project_id: project.id,
                    title: title_from_prompt(&prompt),
                    harness: self.draft_harness,
                    model: self.draft_model.clone(),
                    session_id: None,
                    messages: Vec::new(),
                    updated_at: Utc::now(),
                });
                self.selected_thread = Some(id);
                id
            }
        };

        let thread = self.store.thread_mut(thread_id).expect("thread exists");
        thread.messages.push(Message::User(prompt.clone()));
        thread.updated_at = Utc::now();
        let kind = thread.harness;
        let request = TurnRequest {
            cwd: project.path.clone(),
            prompt,
            model: thread.model.clone(),
            session_id: thread.session_id.clone(),
        };
        self.store.save();
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        self.picker_open = false;

        match harness::start_turn(kind, request) {
            Ok((handle, events)) => {
                self.running.insert(thread_id, handle);
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv_async().await {
                        let done = matches!(event, AgentEvent::Finished);
                        let alive = this
                            .update(cx, |this, cx| this.apply_event(thread_id, event, cx))
                            .is_ok();
                        if done || !alive {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(err) => {
                self.apply_event(thread_id, AgentEvent::Error(err.to_string()), cx);
            }
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.selected_thread.and_then(|id| self.running.get(&id)) {
            handle.cancel();
        }
        cx.notify();
    }

    fn apply_event(&mut self, thread_id: Uuid, event: AgentEvent, cx: &mut Context<Self>) {
        let Some(thread) = self.store.thread_mut(thread_id) else { return };
        match event {
            AgentEvent::Session(id) => thread.session_id = Some(id),
            AgentEvent::Text(text) => thread.messages.push(Message::Assistant(text)),
            AgentEvent::Tool { title, detail } => {
                thread.messages.push(Message::Tool { title, detail })
            }
            AgentEvent::Error(err) => thread.messages.push(Message::Error(err)),
            AgentEvent::Finished => {
                self.running.remove(&thread_id);
            }
        }
        if let Some(thread) = self.store.thread_mut(thread_id) {
            thread.updated_at = Utc::now();
        }
        self.store.save();
        if self.selected_thread == Some(thread_id) {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- sidebar

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex().gap(px(1.));
        for project in self.store.projects.clone() {
            let pid = project.id;
            let is_current = self.selected_project == Some(pid) && self.selected_thread.is_none();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("project-{pid}")))
                    .group("project-row")
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(is_current, |d| d.bg(c(theme::SELECTED)))
                    .hover(|d| d.bg(c(theme::SURFACE)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(pid, cx)))
                    .child(
                        Icon::new(if project.expanded {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .size_4()
                        .text_color(c(theme::TEXT_MUTED)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(theme::TEXT))
                            .child(project.name.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("new-in-{pid}")))
                            .invisible()
                            .group_hover("project-row", |d| d.visible())
                            .p_0p5()
                            .rounded_sm()
                            .hover(|d| d.bg(c(theme::SURFACE_HOVER)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.new_thread(Some(pid), window, cx);
                            }))
                            .child(Icon::new(IconName::Plus).size_3p5().text_color(c(theme::TEXT_MUTED))),
                    ),
            );

            if project.expanded {
                for thread in self.store.threads_of(pid) {
                    let tid = thread.id;
                    let selected = self.selected_thread == Some(tid);
                    let running = self.running.contains_key(&tid);
                    list = list.child(
                        h_flex()
                            .id(SharedString::from(format!("thread-{tid}")))
                            .h(px(30.))
                            .pl(px(32.))
                            .pr_2()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected, |d| d.bg(c(theme::SELECTED)))
                            .when(!selected, |d| d.hover(|d| d.bg(c(theme::SURFACE))))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_thread(tid, cx)))
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_sm()
                                    .text_color(c(if selected { theme::TEXT } else { theme::TEXT_MUTED }))
                                    .child(thread.title.clone()),
                            )
                            .child(if running {
                                Icon::new(IconName::LoaderCircle)
                                    .size_3p5()
                                    .text_color(c(theme::harness_color(thread.harness)))
                                    .with_animation(
                                        SharedString::from(format!("spin-{tid}")),
                                        Animation::new(std::time::Duration::from_millis(900)).repeat(),
                                        |icon, t| icon.rotate(percentage(t)),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(tint(theme::harness_color(thread.harness), 0x90))
                                    .into_any_element()
                            }),
                    );
                }
            }
        }

        v_flex()
            .w(px(264.))
            .h_full()
            .flex_shrink_0()
            .bg(c(theme::BG_SIDEBAR))
            .border_r_1()
            .border_color(c(theme::BORDER))
            // New thread
            .child(
                div().px_2().pt_3().pb_2().child(
                    h_flex()
                        .id("new-thread")
                        .h(px(32.))
                        .px_2()
                        .gap_2()
                        .rounded_md()
                        .cursor_pointer()
                        .text_sm()
                        .text_color(c(theme::TEXT))
                        .hover(|d| d.bg(c(theme::SURFACE)))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.new_thread(None, window, cx)),
                        )
                        .child(Icon::new(IconName::Plus).size_4().text_color(c(theme::TEXT_MUTED)))
                        .child("New thread"),
                ),
            )
            // Projects header
            .child(
                h_flex()
                    .px_4()
                    .pt_2()
                    .pb_1()
                    .justify_between()
                    .child(section_label("Projects"))
                    .child(icon_button("add-project", IconName::Plus).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.adding_project = !this.adding_project;
                            this.project_error = None;
                            if this.adding_project {
                                this.path_input.read(cx).focus_handle(cx).focus(window, cx);
                            }
                            cx.notify();
                        },
                    ))),
            )
            .when(self.adding_project, |d| d.child(self.render_add_project(cx)))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .child(list)
                    .when(self.store.projects.is_empty() && !self.adding_project, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c(theme::TEXT_FAINT))
                                .child("Add a folder to start working with an agent."),
                        )
                    }),
            )
            // Harness availability
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_1p5()
                    .border_t_1()
                    .border_color(c(theme::BORDER))
                    .child(section_label("Harnesses"))
                    .children(HarnessKind::ALL.map(|kind| {
                        let ok = self.installed.get(&kind).copied().unwrap_or(false);
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(c(if ok { theme::SUCCESS } else { theme::TEXT_FAINT })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(c(if ok { theme::TEXT_MUTED } else { theme::TEXT_FAINT }))
                                    .child(kind.label()),
                            )
                            .when(!ok, |d| {
                                d.child(div().text_color(c(theme::TEXT_FAINT)).child("not installed"))
                            })
                    })),
            )
    }

    fn render_add_project(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .mx_2()
            .mb_2()
            .p_2()
            .gap_2()
            .rounded_lg()
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::BORDER))
            .child(Input::new(&self.path_input).small())
            .when_some(self.project_error.clone(), |d, err| {
                d.child(div().text_xs().text_color(c(theme::DANGER)).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        pill_button("browse", "Browse…", false)
                            .on_click(cx.listener(|this, _, _, cx| this.browse_for_project(cx))),
                    )
                    .child(
                        pill_button("add", "Add", true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_project_path(window, cx)
                            })),
                    ),
            )
    }

    // ---------------------------------------------------------------- main

    fn render_header(&self) -> impl IntoElement {
        let project = self.selected_project.and_then(|id| self.store.project(id));
        let thread = self.selected_thread.and_then(|id| self.store.thread(id));
        h_flex()
            .h(px(52.))
            .px_5()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(c(theme::BORDER))
            .text_sm()
            .when_some(project, |d, p| {
                d.child(Icon::new(IconName::Folder).size_4().text_color(c(theme::TEXT_MUTED)))
                    .child(div().text_color(c(theme::TEXT_MUTED)).child(p.name.clone()))
                    .child(Icon::new(IconName::ChevronRight).size_3p5().text_color(c(theme::TEXT_FAINT)))
            })
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(theme::TEXT))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(thread.map(|t| t.title.clone()).unwrap_or_else(|| "New thread".into())),
            )
            .child(div().flex_1())
            .when_some(project, |d, p| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c(theme::TEXT_FAINT))
                        .child(p.path.display().to_string()),
                )
            })
    }

    fn render_conversation(&self, thread: &Thread, running: bool) -> impl IntoElement {
        let mut col = v_flex().w_full().max_w(px(760.)).mx_auto().px_6().py_8().gap_4();
        for (ix, message) in thread.messages.iter().enumerate() {
            col = col.child(match message {
                Message::User(text) => h_flex()
                    .w_full()
                    .justify_end()
                    .child(
                        div()
                            .max_w(px(560.))
                            .px_4()
                            .py_2p5()
                            .rounded(px(18.))
                            .bg(c(theme::SURFACE))
                            .border_1()
                            .border_color(c(theme::BORDER))
                            .text_sm()
                            .text_color(c(theme::TEXT))
                            .child(text.clone()),
                    )
                    .into_any_element(),
                Message::Assistant(text) => div()
                    .w_full()
                    .text_sm()
                    .text_color(c(theme::TEXT))
                    .child(
                        TextView::markdown(
                            SharedString::from(format!("md-{}-{ix}", thread.id)),
                            text.clone(),
                        )
                        .selectable(true),
                    )
                    .into_any_element(),
                Message::Tool { title, detail } => v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(c(theme::TEXT_MUTED))
                            .child(Icon::new(tool_icon(title)).size_3p5().text_color(c(theme::TEXT_FAINT)))
                            .child(title.clone()),
                    )
                    .when_some(detail.clone(), |d, detail| {
                        d.child(
                            div()
                                .ml(px(22.))
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(c(theme::BG_SIDEBAR))
                                .border_1()
                                .border_color(c(theme::BORDER))
                                .font_family("monospace")
                                .text_xs()
                                .text_color(c(theme::TEXT_MUTED))
                                .child(truncate(&detail, 400)),
                        )
                    })
                    .into_any_element(),
                Message::Error(err) => h_flex()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(tint(theme::DANGER, 0x14))
                    .border_1()
                    .border_color(tint(theme::DANGER, 0x40))
                    .text_sm()
                    .text_color(c(theme::DANGER))
                    .child(Icon::new(IconName::CircleAlert).size_4().mt_0p5())
                    .child(div().flex_1().child(err.clone()))
                    .into_any_element(),
            });
        }
        if running {
            let color = theme::harness_color(thread.harness);
            col = col.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(c(theme::TEXT_MUTED))
                    .child(
                        div().size(px(8.)).rounded_full().bg(c(color)).with_animation(
                            "pulse",
                            Animation::new(std::time::Duration::from_millis(1200))
                                .repeat()
                                .with_easing(pulsating_between(0.25, 1.0)),
                            |d, t| d.opacity(t),
                        ),
                    )
                    .child(format!("{} is working…", thread.harness.label())),
            );
        }
        div()
            .id("conversation")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(col)
    }

    fn render_empty(&self) -> impl IntoElement {
        let project = self.selected_project.and_then(|id| self.store.project(id));
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(theme::TEXT))
                    .child(if project.is_some() { "What should we build?" } else { "Welcome to Harness" }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(c(theme::TEXT_MUTED))
                    .child(match project {
                        Some(p) => format!("New thread in {}", p.name),
                        None => "Add a project from the sidebar to get started.".to_string(),
                    }),
            )
    }

    fn render_composer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (kind, model) = self.current_harness();
        let running = self.selected_thread.is_some_and(|id| self.running.contains_key(&id));
        let has_project = self.selected_project.is_some();
        let model_label = kind
            .models()
            .iter()
            .find(|(_, m)| m.map(str::to_string) == model)
            .map(|(label, _)| *label)
            .unwrap_or_else(|| model.as_deref().unwrap_or("Default"));
        let color = theme::harness_color(kind);

        let send_button = div()
            .id("send")
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .map(|d| {
                if running {
                    d.bg(c(theme::TEXT))
                        .child(div().size(px(10.)).rounded(px(2.)).bg(c(theme::BG_MAIN)))
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                } else {
                    d.bg(c(theme::TEXT))
                        .hover(|d| d.opacity(0.85))
                        .child(Icon::new(IconName::ArrowUp).size_4().text_color(c(theme::BG_MAIN)))
                        .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
                }
            });

        let picker_button = h_flex()
            .id("harness-picker")
            .h(px(28.))
            .px_2p5()
            .gap_1p5()
            .rounded_full()
            .cursor_pointer()
            .text_xs()
            .text_color(c(theme::TEXT_MUTED))
            .hover(|d| d.bg(c(theme::SURFACE_HOVER)).text_color(c(theme::TEXT)))
            .when(self.picker_open, |d| d.bg(c(theme::SURFACE_HOVER)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.picker_open = !this.picker_open;
                cx.notify();
            }))
            .child(div().size(px(7.)).rounded_full().bg(c(color)))
            .child(div().font_weight(FontWeight::MEDIUM).child(kind.label()))
            .child(div().text_color(c(theme::TEXT_FAINT)).child(model_label.to_string()))
            .child(Icon::new(IconName::ChevronDown).size_3());

        v_flex()
            .w_full()
            .max_w(px(760.))
            .mx_auto()
            .px_6()
            .pb_5()
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .rounded(px(20.))
                    .bg(c(theme::SURFACE))
                    .border_1()
                    .border_color(c(theme::BORDER))
                    .shadow(vec![BoxShadow {
                        color: hsla(0x000000).opacity(0.35),
                        offset: point(px(0.), px(12.)),
                        blur_radius: px(32.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .when(self.picker_open, |d| d.child(self.render_picker(cx)))
                    .child(
                        div()
                            .px_4()
                            .pt_3()
                            .text_sm()
                            .child(Textarea::new(&self.composer).appearance(false).disabled(!has_project)),
                    )
                    .child(
                        h_flex()
                            .px_2()
                            .pb_2()
                            .pt_1()
                            .justify_between()
                            .child(picker_button)
                            .child(send_button),
                    ),
            )
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (current_kind, current_model) = self.current_harness();
        let mut menu = v_flex().p_1p5().gap_0p5();
        for kind in HarnessKind::ALL {
            let installed = self.installed.get(&kind).copied().unwrap_or(false);
            menu = menu.child(
                h_flex()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .gap_2()
                    .child(div().size(px(7.)).rounded_full().bg(c(theme::harness_color(kind))))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(theme::TEXT_MUTED))
                            .child(kind.label()),
                    )
                    .when(!installed, |d| {
                        d.child(div().text_xs().text_color(c(theme::TEXT_FAINT)).child("· not installed"))
                    }),
            );
            for (label, model) in kind.models() {
                let model = model.map(str::to_string);
                let selected = kind == current_kind && model == current_model;
                menu = menu.child(
                    h_flex()
                        .id(SharedString::from(format!("pick-{kind:?}-{label}")))
                        .h(px(28.))
                        .pl(px(23.))
                        .pr_2()
                        .rounded_md()
                        .text_sm()
                        .when(installed, |d| {
                            d.cursor_pointer()
                                .text_color(c(theme::TEXT))
                                .hover(|d| d.bg(c(theme::SURFACE_HOVER)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_harness(kind, model.clone(), cx)
                                }))
                        })
                        .when(!installed, |d| d.text_color(c(theme::TEXT_FAINT)))
                        .child(div().flex_1().child(*label))
                        .when(selected, |d| {
                            d.child(Icon::new(IconName::Check).size_3p5().text_color(c(theme::TEXT)))
                        }),
                );
            }
        }
        deferred(
            anchored().anchor(Anchor::BottomLeft).child(
                div()
                    .occlude()
                    .mb_3()
                    .w(px(260.))
                    .rounded_xl()
                    .bg(c(0x1f1f23))
                    .border_1()
                    .border_color(c(theme::BORDER))
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.picker_open = false;
                        cx.notify();
                    }))
                    .child(menu),
            ),
        )
        .with_priority(1)
    }
}

impl Render for HarnessApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.selected_thread.and_then(|id| self.store.thread(id)).cloned();
        let running = thread.as_ref().is_some_and(|t| self.running.contains_key(&t.id));

        let title_bar = TitleBar::new()
            .bg(c(theme::BG_SIDEBAR))
            .border_color(c(theme::BORDER))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().size(px(14.)).rounded(px(4.)).bg(linear_gradient(
                            135.,
                            linear_color_stop(hsla(0xd97757), 0.),
                            linear_color_stop(hsla(0x8ea4ff), 1.),
                        )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(theme::TEXT))
                            .child("Harness"),
                    ),
            )
            .children(self.render_update_pill(cx));

        window_border().child(
            v_flex()
                .size_full()
                .bg(c(theme::BG_MAIN))
                .text_color(c(theme::TEXT))
                .child(title_bar)
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_sidebar(cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .child(self.render_header())
                                .child(match &thread {
                                    Some(t) => self.render_conversation(t, running).into_any_element(),
                                    None => self.render_empty().into_any_element(),
                                })
                                .child(self.render_composer(cx)),
                        ),
                ),
        )
    }
}

// -------------------------------------------------------------------- helpers

fn icon_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .text_color(c(theme::TEXT_MUTED))
        .hover(|d| d.bg(c(theme::SURFACE)).text_color(c(theme::TEXT)))
        .child(Icon::new(icon).size_4())
}

/// GPUI panics if a hover style is set twice, so variants are chosen here, once.
fn pill_button(id: &'static str, label: &'static str, primary: bool) -> Stateful<Div> {
    let base = div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(label);
    if primary {
        base.bg(c(theme::TEXT))
            .text_color(c(theme::BG_MAIN))
            .hover(|d| d.opacity(0.9))
    } else {
        base.bg(c(theme::SURFACE_HOVER))
            .text_color(c(theme::TEXT))
            .hover(|d| d.bg(c(theme::SELECTED)))
    }
}

fn section_label(text: &'static str) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(theme::TEXT_FAINT))
        .child(text)
}

fn tool_icon(title: &str) -> IconName {
    if title.starts_with("Ran") {
        IconName::SquareTerminal
    } else if title.starts_with("Searched the web") {
        IconName::Globe
    } else if title.starts_with("Searched") {
        IconName::Search
    } else if title.starts_with("Read") {
        IconName::Eye
    } else {
        IconName::FileText
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn expand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest.trim_start_matches(['/', '\\']));
        }
    }
    PathBuf::from(raw)
}
