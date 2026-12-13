//! Settings and the bottom bar share the same ordered shortcuts.
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use mulch_launcher::toolbar::{Program, Shortcut, installed_programs};

pub(super) struct Picker {
    input: Entity<InputState>,
    _subscription: Subscription,
    programs: Option<Vec<Program>>,
    scroll: ScrollHandle,
}

#[derive(Clone)]
struct DraggedShortcut {
    id: String,
    name: String,
    icon: Option<PathBuf>,
    offset: Point<Pixels>,
}

impl Render for DraggedShortcut {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .relative()
            .left(self.offset.x - px(16.))
            .top(self.offset.y + px(12.))
            .rounded_md()
            .shadow_md()
            .bg(cx.theme().popover)
            .p_1()
            .gap_2()
            .child(launcher_glyph(&self.name, self.icon.clone(), cx.theme().muted_foreground))
            .child(div().text_sm().max_w(px(180.)).truncate().child(self.name.clone()))
    }
}

fn draggable(row: Stateful<Div>, item: &Shortcut, horizontal: bool, cx: &mut Context<MulchApp>) -> Stateful<Div> {
    let owner = cx.entity().downgrade();
    let drag = DraggedShortcut {
        id: item.id.clone(),
        name: item.name.clone(),
        icon: item.icon.clone(),
        offset: Point::default(),
    };
    let row = row.relative().cursor_grab().on_drag(drag, move |drag, offset, _, cx| {
        owner
            .update(cx, |app, cx| {
                app.dragging_shortcut = true;
                app.confirm_shortcut = None;
                cx.notify();
            })
            .ok();
        cx.new(|_| DraggedShortcut { offset, ..drag.clone() })
    });
    // Each half owns both the insertion line and the drop. Extend through
    // the gap so dropping directly on the line works too.
    let gap = if horizontal { LAUNCHER_GAP / 2. } else { 4. };
    row.children([false, true].map(|after| {
        let target = item.id.clone();
        let zone = div().absolute();
        let zone = if horizontal {
            zone.top_0().bottom_0().map(|s| {
                if after { s.left(relative(0.5)).right(px(-gap)) } else { s.left(px(-gap)).right(relative(0.5)) }
            })
        } else {
            zone.left_0().right_0().map(|s| {
                if after { s.top(relative(0.5)).bottom(px(-gap)) } else { s.top(px(-gap)).bottom(relative(0.5)) }
            })
        };
        zone.drag_over::<DraggedShortcut>(move |style, _, _, cx| {
            let style = style.border_color(cx.theme().primary);
            match (horizontal, after) {
                (true, true) => style.border_r_2(),
                (true, false) => style.border_l_2(),
                (false, true) => style.border_b_2(),
                (false, false) => style.border_t_2(),
            }
        })
        .on_drop(cx.listener(move |app, drag: &DraggedShortcut, _, cx| {
            let apps = app.shortcuts();
            app.settings.toolbar.move_app(&apps, &drag.id, &target, after);
            app.settings.save();
            cx.notify();
        }))
    }))
}

pub(super) fn page(app: WeakEntity<MulchApp>) -> setting::SettingPage {
    let content = setting::SettingItem::render(move |_, window, cx| {
        app.update(cx, |app, cx| app.shortcut_settings(window, cx)).unwrap_or_else(|_| div().into_any_element())
    });
    setting::SettingPage::new("Apps").group(setting::SettingGroup::new().item(content))
}

impl MulchApp {
    fn shortcuts(&self) -> Vec<Shortcut> {
        let mut apps = self.settings.toolbar.shortcuts(self.launchers.iter().chain(&self.social));
        for app in &mut apps {
            if app.custom {
                app.icon = match &app.action {
                    Action::Exe { path, .. } => self.shortcut_icons.get(path).cloned(),
                    Action::StoreApp(id) => {
                        self.shortcut_icons.get(&PathBuf::from(format!(r"shell:AppsFolder\{id}"))).cloned()
                    }
                    _ => None,
                };
            }
            if let Some(icon) = &app.icon
                && let Some(sized) = self.sized_icons.get(icon)
            {
                app.icon = Some(sized.clone());
            }
        }
        apps
    }

    pub(super) fn load_shortcut_icons(&self, cx: &mut Context<Self>) {
        let paths: Vec<_> = self.settings.toolbar.paths().filter(|p| !self.shortcut_icons.contains_key(p)).collect();
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let icons = cx.background_spawn(async move { art::shortcut_icons(paths) }).await;
            this.update(cx, |app, cx| {
                app.shortcut_icons.extend(icons);
                app.size_icons(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn launcher_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = h_flex()
            .id("toolbar-apps")
            .max_w_full()
            .gap(px(LAUNCHER_GAP))
            .overflow_x_scroll()
            .track_scroll(&self.shortcut_scroll)
            .on_scroll_wheel(cx.listener(|app, event: &ScrollWheelEvent, window, cx| {
                let scroll = &app.shortcut_scroll;
                let delta = event.delta.pixel_delta(window.line_height());
                let x = (scroll.offset().x + delta.x + delta.y).clamp(-scroll.max_offset().x, px(0.));
                scroll.set_offset(point(x, px(0.)));
                cx.notify();
            }));
        let mut separated = false;
        for (ix, app) in self.shortcuts().into_iter().filter(|a| !a.hidden).enumerate() {
            if app.social && !separated && ix > 0 && self.settings.toolbar.automatic_order() {
                row = row.child(div().flex_shrink_0().w(px(LAUNCHER_SIZE / 2.)));
            }
            separated |= app.social;
            let name = app.name.clone();
            let tip = format!("Open {name}");
            let icon = div()
                .id(SharedString::from(format!("shortcut-{}", app.id)))
                .size(px(LAUNCHER_SIZE))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .when(!cx.has_active_drag(), |this| this.hover(|s| s.bg(cx.theme().list_hover)))
                .child(launcher_glyph(&name, app.icon.clone(), cx.theme().muted_foreground));
            // Launch only on a completed click, never when starting a drag.
            let icon = draggable(icon, &app, true, cx)
                .on_click(cx.listener(move |_, _, window, cx| run_action(&app.action, &name, window, cx)));
            row = row.child(with_tooltip(icon, tip));
        }
        row.into_any_element()
    }

    fn browse_shortcut(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an app (.exe)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |app, cx| {
                let apps = app.shortcuts();
                app.shortcut_error = app.settings.toolbar.add(path, &apps).err();
                if app.shortcut_error.is_none() {
                    app.app_picker = None;
                }
                app.settings.save();
                app.load_shortcut_icons(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_shortcut = None;
        self.shortcut_error = None;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search installed apps"));
        let subscription = cx.subscribe(&input, |app, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(picker) = &app.app_picker
            {
                picker.scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        self.app_picker = Some(Picker {
            input: input.clone(),
            _subscription: subscription,
            programs: None,
            scroll: ScrollHandle::new(),
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let programs = cx.background_spawn(async { installed_programs() }).await;
            let Ok(paths) = this.update(cx, |app, cx| {
                if let Some(picker) = &mut app.app_picker
                    && picker.input == input
                {
                    if programs.is_err() {
                        app.shortcut_error = Some("Couldn't load installed apps. Browse to choose a file.".into());
                    }
                    let programs = programs.unwrap_or_default();
                    let sources: Vec<_> = programs
                        .iter()
                        .map(Program::icon_source)
                        .filter(|p| !app.shortcut_icons.contains_key(p))
                        .collect();
                    picker.programs = Some(programs);
                    cx.notify();
                    return sources;
                }
                Vec::new()
            }) else {
                return;
            };
            // Show names immediately. Stop loading icons once the picker closes.
            for chunk in paths.chunks(16) {
                let batch = chunk.to_vec();
                let icons = cx.background_spawn(async move { art::shortcut_icons(batch) }).await;
                if !this
                    .update(cx, |app, cx| {
                        app.shortcut_icons.extend(icons);
                        let active = app.app_picker.as_ref().is_some_and(|p| p.input == input);
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn picker(&self, picker: &Picker, apps: &[Shortcut], window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let query = picker.input.read(cx).value().trim().to_lowercase();
        let muted = cx.theme().muted_foreground;
        let mut results = v_flex()
            .id("installed-programs")
            .max_h((window.viewport_size().height * SETTINGS_HEIGHT_SHARE - px(240.)).max(px(104.)))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll);
        let mut count = 0;
        for (ix, program) in picker.programs.iter().flatten().enumerate() {
            if !program.name.to_lowercase().contains(&query) {
                continue;
            }
            count += 1;
            let existing = program.existing(apps);
            let added = existing.is_some_and(|a| !a.hidden);
            let label = if added {
                "Added"
            } else if existing.is_some() {
                "Restore"
            } else {
                "Add"
            };
            let icon = self.shortcut_icons.get(&program.icon_source()).cloned();
            let program = program.clone();
            results = results.child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap_2()
                    .py_1()
                    .child(div().w(px(LAUNCHER_ICON)).child(launcher_glyph(&program.name, icon, muted)))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(program.name.clone()))
                    .child(Button::new(("pick-app", ix)).ghost().label(label).disabled(added).on_click(cx.listener(
                        move |app, _, _, cx| {
                            let apps = app.shortcuts();
                            app.settings.toolbar.add_program(program.clone(), &apps);
                            app.settings.save();
                            app.app_picker = None;
                            app.shortcut_error = None;
                            app.load_shortcut_icons(cx);
                            cx.notify();
                        },
                    ))),
            );
        }
        if count == 0 && self.shortcut_error.is_none() {
            results = results.child(div().text_sm().text_color(muted).child(if picker.programs.is_none() {
                "Loading installed apps…"
            } else {
                "No matches. Browse to choose an .exe file."
            }));
        }
        v_flex()
            .w_full()
            .gap_2()
            .child(h_flex().justify_between().child(div().font_semibold().child("Add app")).child(
                Button::new("close-picker").ghost().label("Cancel").on_click(cx.listener(|app, _, _, cx| {
                    app.app_picker = None;
                    app.shortcut_error = None;
                    cx.notify();
                })),
            ))
            .child(
                h_flex().gap_2().child(div().flex_1().min_w_0().child(Input::new(&picker.input))).child(
                    Button::new("browse-app")
                        .outline()
                        .label("Browse…")
                        .on_click(cx.listener(|app, _, _, cx| app.browse_shortcut(cx))),
                ),
            )
            .children(self.shortcut_error.clone().map(|e| div().text_sm().child(e)))
            .child(results)
            .into_any_element()
    }

    fn shortcut_settings(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let apps = self.shortcuts();
        if let Some(picker) = &self.app_picker {
            return self.picker(picker, &apps, window, cx);
        }
        let visible = apps.iter().filter(|a| !a.hidden).count();
        let muted = cx.theme().muted_foreground;
        let mut list = v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex().justify_between().child(div().font_semibold().child("Bottom bar")).child(
                    Button::new("add-app")
                        .outline()
                        .label("Add app…")
                        .on_click(cx.listener(|app, _, window, cx| app.open_picker(window, cx))),
                ),
            )
            .child(div().text_sm().text_color(muted).child("Drag apps here or on the bottom bar to reorder them."))
            .children(self.shortcut_error.clone().map(|error| div().text_sm().child(error)));
        for (ix, item) in apps.into_iter().enumerate() {
            if ix == visible {
                list = list.child(div().pt_2().font_semibold().child("Hidden apps"));
            }
            let id = item.id.clone();
            let confirming = self.confirm_shortcut.as_ref() == Some(&id);
            let label = if confirming { format!("Remove {}?", item.name) } else { item.name.clone() };
            let title = h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(launcher_glyph(&item.name, item.icon.clone(), muted))
                .child(div().truncate().text_sm().child(label));
            let target = match &item.action {
                Action::Exe { path, .. } => path.display().to_string(),
                Action::StoreApp(_) if item.custom => format!("{} (Start menu)", item.name),
                _ => format!("{} (automatically detected)", item.id),
            };
            let title = with_tooltip(title.id(("target", ix)), target);
            let mut row = h_flex()
                .id(("shortcut-row", ix))
                .w_full()
                .rounded_md()
                .gap_1()
                .px_1()
                .when(!cx.has_active_drag(), |this| this.hover(|style| style.bg(cx.theme().list_hover)))
                .child(title);
            if item.hidden {
                row = row.child(Button::new(("show", ix)).outline().label("Restore").on_click(cx.listener(
                    move |app, _, _, cx| {
                        app.settings.toolbar.show(&id);
                        app.settings.save();
                        cx.notify();
                    },
                )));
            } else if confirming {
                row = row
                    .child(Button::new("cancel-removal").outline().label("Cancel").on_click(cx.listener(
                        |app, _, _, cx| {
                            app.confirm_shortcut = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("confirm-removal")
                            .danger()
                            .label("Remove")
                            .tooltip("Only the shortcut is removed")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.settings.toolbar.remove(&id);
                                app.confirm_shortcut = None;
                                app.settings.save();
                                cx.notify();
                            })),
                    );
            } else {
                row = draggable(row, &item, false, cx).child(
                    Button::new(("remove", ix))
                        .ghost()
                        .icon(Icon::empty().path("mulch/trash.svg"))
                        .tooltip("Remove from bottom bar")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.confirm_shortcut = Some(id.clone());
                            app.shortcut_error = None;
                            cx.notify();
                        })),
                );
            }
            list = list.child(row);
        }
        list.into_any_element()
    }
}
