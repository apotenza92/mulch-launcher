//! Settings and the bottom bar share the same ordered shortcuts.
use super::*;
use mulch_launcher::toolbar::Shortcut;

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
            .top(self.offset.y - px(16.))
            .rounded_md()
            .shadow_md()
            .bg(cx.theme().popover)
            .p_1()
            .gap_2()
            .child(launcher_glyph(&self.name, self.icon.clone(), cx.theme().muted_foreground))
            .child(div().text_sm().max_w(px(180.)).truncate().child(self.name.clone()))
    }
}

fn draggable(row: Stateful<Div>, item: &Shortcut, cx: &mut Context<MulchApp>) -> Stateful<Div> {
    let target = item.id.clone();
    let owner = cx.entity().downgrade();
    let drag = DraggedShortcut {
        id: item.id.clone(),
        name: item.name.clone(),
        icon: item.icon.clone(),
        offset: Point::default(),
    };
    row.cursor_grab()
        .on_drag(drag, move |drag, offset, _, cx| {
            owner
                .update(cx, |app, cx| {
                    app.dragging_shortcut = true;
                    app.confirm_shortcut = None;
                    cx.notify();
                })
                .ok();
            cx.new(|_| DraggedShortcut { offset, ..drag.clone() })
        })
        .drag_over::<DraggedShortcut>(|s, _, _, cx| s.bg(cx.theme().list_active))
        .on_drop(cx.listener(move |app, drag: &DraggedShortcut, _, cx| {
            let apps = app.shortcuts();
            app.settings.toolbar.move_app(&apps, &drag.id, &target);
            app.settings.save();
            cx.notify();
        }))
}

pub(super) fn page(app: WeakEntity<MulchApp>) -> setting::SettingPage {
    let content = setting::SettingItem::render(move |_, _, cx| {
        app.update(cx, |app, cx| app.shortcut_settings(cx)).unwrap_or_else(|_| div().into_any_element())
    });
    setting::SettingPage::new("Apps").group(setting::SettingGroup::new().item(content))
}

impl MulchApp {
    fn shortcuts(&self) -> Vec<Shortcut> {
        let mut apps = self.settings.toolbar.shortcuts(self.launchers.iter().chain(&self.social));
        for app in &mut apps {
            if app.custom
                && let Action::Exe { path, .. } = &app.action
                && app.icon.is_none()
            {
                app.icon = self.shortcut_icons.get(path).cloned();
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
        let paths: Vec<_> =
            self.settings.toolbar.paths().filter(|p| !self.shortcut_icons.contains_key(*p)).cloned().collect();
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let icons = cx
                .background_spawn(async move {
                    paths.into_iter().filter_map(|p| Some((p.clone(), art::executable_icon(&p)?))).collect::<Vec<_>>()
                })
                .await;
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
                .hover(|s| s.bg(cx.theme().list_hover))
                .child(launcher_glyph(&name, app.icon.clone(), cx.theme().muted_foreground));
            // Launch only on a completed click, never when starting a drag.
            let icon = draggable(icon, &app, cx)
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
                app.settings.save();
                app.load_shortcut_icons(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn shortcut_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let apps = self.shortcuts();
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
                        .on_click(cx.listener(|app, _, _, cx| app.browse_shortcut(cx))),
                ),
            )
            .child(div().text_sm().text_color(muted).child("Drag apps here or on the bottom bar to reorder them."))
            .children(self.shortcut_error.clone().map(|error| div().text_sm().child(error)));
        for (ix, item) in apps.into_iter().enumerate() {
            if ix == visible {
                list = list.child(div().pt_2().font_semibold().child("Hidden apps"));
            }
            let id = item.id.clone();
            let title = h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(launcher_glyph(&item.name, item.icon.clone(), muted))
                .child(div().truncate().text_sm().child(item.name.clone()));
            let target = match &item.action {
                Action::Exe { path, .. } => path.display().to_string(),
                _ => format!("{} (automatically detected)", item.id),
            };
            let title = with_tooltip(title.id(("target", ix)), target);
            let mut row = h_flex()
                .id(("shortcut-row", ix))
                .w_full()
                .rounded_md()
                .gap_1()
                .px_1()
                .hover(|style| style.bg(cx.theme().list_hover))
                .child(title);
            if item.hidden {
                row = row.child(Button::new(("show", ix)).outline().label("Restore").on_click(cx.listener(
                    move |app, _, _, cx| {
                        app.settings.toolbar.show(&id);
                        app.settings.save();
                        cx.notify();
                    },
                )));
            } else if self.confirm_shortcut.as_ref() == Some(&id) {
                row = row
                    .child(Button::new("cancel-removal").outline().label("Cancel").on_click(cx.listener(
                        |app, _, _, cx| {
                            app.confirm_shortcut = None;
                            cx.notify();
                        },
                    )))
                    .child(Button::new("confirm-removal").danger().label("Remove").on_click(cx.listener(
                        move |app, _, _, cx| {
                            app.settings.toolbar.remove(&id);
                            app.confirm_shortcut = None;
                            app.settings.save();
                            cx.notify();
                        },
                    )));
                list = list.child(
                    div()
                        .text_sm()
                        .child(format!("Remove {} from the bottom bar? The app stays installed.", item.name)),
                );
            } else {
                row = draggable(row, &item, cx).child(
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
