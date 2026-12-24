//! Library controls above the game grid, app shortcuts below it.

mod toolbar;

use gpui_kit::base::{Presence, Spring, Stagger, StaggerOrigin, Transition, spring};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::theme::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{setting, *};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use mulch_art as art;
use mulch_discover::Suggestion;
use mulch_history::{self as history, History};
use mulch_launcher::launch;
use mulch_launcher::layout::{
    COVER_ASPECT, GRID_GAP, HEADING_HEIGHT, LABEL_HEIGHT, TILE_WIDTH, columns, grid_width, prompt_placement,
};
use mulch_launcher::scan::{self, Action, Art, Game, Launcher, Platform, ScanResult};
use mulch_launcher::settings::{GameSort, Settings, ThemeChoice, WindowPlace};
use mulch_launcher::sizes::{self, Sizes};
use mulch_launcher::updates::{self, Status, Updater};
use mulch_manual as manual;
use mulch_posters as posters;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crate::background::{self, Tray, TrayCommand};

const APP_NAME: &str = "MulchLauncher";
/// MulchLauncher's page in the Microsoft Store app.
const STORE_PAGE: &str = "ms-windows-store://pdp/?ProductId=9N541CCDWDQH";

/// `hidden`: Windows started it, so it starts in the tray.
pub fn run(hidden: bool) {
    mulch_launcher::trace::mark("creating app");
    let app = gpui_kit::application();
    mulch_launcher::trace::mark("app created");
    app.with_assets(crate::assets::Assets).run(move |cx| {
        mulch_launcher::trace::mark("app running");
        gpui_kit::init(cx);
        mulch_launcher::trace::mark("kit init");
        let settings = Settings::load();
        Theme::change(theme_mode(settings.theme, cx.window_appearance()), None, cx);
        finish_theme(cx);

        let options = WindowOptions {
            // Our own slim title bar (see `title_bar`). The title is still
            // set for the taskbar and Alt+Tab.
            titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..TitleBar::title_bar_options() }),
            app_owns_titlebar_drag: true,
            window_background: WindowBackgroundAppearance::Opaque,
            window_bounds: Some(initial_window_bounds(settings.window, cx)),
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
            app_id: Some(APP_NAME.into()),
            show: !hidden,
            focus: !hidden,
            ..Default::default()
        };
        mulch_launcher::trace::mark("opening window");
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MulchApp::new(window, cx)))
            .expect("failed to open the window");
        mulch_launcher::trace::mark("window opened");
    });
}

struct MulchApp {
    games: Vec<Game>,
    launchers: Vec<Launcher>,
    /// Installed chat apps (Discord, ...).
    social: Vec<Launcher>,
    // Async replies must never replace a confirmation under the pointer.
    popups: VecDeque<Popup>,
    popup_focus: Option<FocusHandle>,
    /// The native window, once known.
    hwnd: Option<isize>,
    /// The window's size rules are in place (see `update_window_metrics`).
    size_hook_installed: bool,
    /// Launcher icons resampled to exactly their size on screen (by original),
    /// and the display scale they were made for.
    sized_icons: HashMap<PathBuf, PathBuf>,
    shortcut_icons: HashMap<PathBuf, PathBuf>,
    shortcut_scroll: ScrollHandle,
    search: Entity<InputState>,
    _search_subscription: Subscription,
    compact_search_open: bool,
    app_picker: Option<toolbar::Picker>,
    confirm_shortcut: Option<String>,
    dragging_shortcut: bool,
    shortcut_error: Option<String>,
    icon_scale: f32,
    /// What to draw for a game's art, by its file: a poster-shaped backdrop
    /// for an icon, and a 2:3 crop for a poster that isn't 2:3.
    backdrops: HashMap<PathBuf, PathBuf>,
    /// The game tile under the mouse, which shows its full name.
    hovered_tile: Option<usize>,
    scanning: bool,
    rescan_requested: bool,
    /// A new user's found games are being looked for and added.
    adding_found_games: bool,
    artwork_initialized: bool,
    /// The added game whose Remove button was clicked once (the next click removes).
    confirm_remove: Option<String>,
    /// Whether the window is the active one (it only re-checks the library then).
    active: bool,
    /// A quiet re-check of the library is running.
    checking: bool,
    /// Games still waiting for their poster (being looked up or downloaded):
    /// they show a spinner rather than a stand-in icon until it arrives.
    art_pending: HashSet<String>,
    /// Each launcher's icon as a one-colour glyph (light ink, dark ink), for poster buttons.
    glyphs: HashMap<Platform, (PathBuf, PathBuf)>,
    /// When a poster button was last pressed, so the click on the tile under
    /// it doesn't also count (as half of a double-click to play).
    action_pressed: Option<std::time::Instant>,
    /// When each game was last played, for sorting most recent first.
    history: History,
    /// How much disk each game takes, shown on hover.
    sizes: Sizes,
    /// The install path measured for each game this run.
    measured: HashMap<String, Option<PathBuf>>,
    /// Sizes are being measured in the background.
    measuring: bool,
    /// The theme the user chose (light, dark or following Windows), remembered.
    settings: Settings,
    /// Whether MulchLauncher starts with Windows (asked once, then kept here).
    starts_with_windows: bool,
    /// The tray icon, which keeps the app running with its window closed.
    tray: Option<Tray>,
    /// Where each pinned game is with its updates.
    update_status: HashMap<String, Status>,
    /// Keeps pinned games up to date (used off the UI thread).
    updater: Arc<Mutex<Updater>>,
    /// An update check is running, and another was asked for meanwhile.
    checking_updates: bool,
    recheck_updates: bool,
    /// Games just pinned, until their first status: if their launcher must
    /// restart to turn on auto update, the user is asked.
    just_pinned: HashMap<String, Point<Pixels>>,
    /// Each tile's place on screen in the last frame, so that a tile that a
    /// pin or an unpin moves can go from its old place to its new one.
    tile_places: Rc<RefCell<TilePlaces>>,
    /// How many times a game was pinned or unpinned in this run: each time
    /// starts a new move.
    moves: u32,
    /// The game that flies to its new place while the tiles move, until the
    /// move ends. None when nothing moves.
    flight: Option<String>,
    /// How much of the move is left this frame: 1 at the start, 0 at the end.
    move_left: f32,
    /// How many frames the window drew.
    frame: u64,
    /// The tiles' entrance: its number (a new one each time the window
    /// opens) and when it started.
    entrance: (u32, std::time::Instant),
    /// The poster button under the mouse, and the poster button pressed.
    hovered_button: Option<String>,
    pressed_button: Option<String>,
    /// The Pinned bar's sideways scroll.
    pinned_scroll: ScrollHandle,
    /// The collapsed Pinned bar's row, and the library's scroll.
    pinned_strip_scroll: ScrollHandle,
    library_scroll: ScrollHandle,
    /// The library is scrolled down: the Pinned bar shows as a small strip.
    pins_collapsed: bool,
    /// The game whose poster is hovered in the strip (it shows larger).
    strip_hovered: Option<String>,
    /// A game just pinned, to scroll into view in the bar.
    scroll_to_pinned: Option<String>,
    _subscriptions: Vec<Subscription>,
    /// Where the window opened. It is saved only after the user changes it.
    opened_place: Option<WindowPlace>,
    /// Saves the window's place a short time after the last move or resize.
    window_save: Option<Task<()>>,
}

/// How often to re-check the installed games while the window is active.
const LIBRARY_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// How often to look for running games (to record them as played).
const PLAY_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Programs on this PC that look like games, to add with a tick.
struct AddPanel {
    anchor_x: Pixels,
    /// None while still looking.
    suggestions: Option<Vec<Suggestion>>,
    selected: HashSet<PathBuf>,
}

impl MulchApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        mulch_launcher::trace::mark("app new");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search games"));
        let search_subscription = cx.subscribe(&search, |app, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                app.reset_library(cx);
            }
        });
        let mut app = Self {
            games: Vec::new(),
            launchers: Vec::new(),
            social: Vec::new(),
            popups: VecDeque::new(),
            popup_focus: None,
            settings: Settings::load(),
            starts_with_windows: background::start_with_windows(),
            tray: Tray::new(),
            update_status: HashMap::new(),
            updater: Arc::default(),
            checking_updates: false,
            recheck_updates: false,
            just_pinned: HashMap::new(),
            tile_places: Rc::default(),
            moves: 0,
            flight: None,
            move_left: 0.,
            frame: 0,
            entrance: (0, std::time::Instant::now()),
            hovered_button: None,
            pressed_button: None,
            pinned_scroll: ScrollHandle::new(),
            pinned_strip_scroll: ScrollHandle::new(),
            library_scroll: ScrollHandle::new(),
            pins_collapsed: false,
            strip_hovered: None,
            scroll_to_pinned: None,

            hwnd: native_window(window),
            size_hook_installed: false,
            sized_icons: HashMap::new(),
            shortcut_icons: HashMap::new(),
            shortcut_scroll: ScrollHandle::new(),
            search,
            _search_subscription: search_subscription,
            compact_search_open: false,
            app_picker: None,
            confirm_shortcut: None,
            dragging_shortcut: false,
            shortcut_error: None,
            icon_scale: 1.,
            backdrops: HashMap::new(),
            hovered_tile: None,
            scanning: false,
            rescan_requested: false,
            adding_found_games: false,
            artwork_initialized: false,
            confirm_remove: None,
            active: true,
            checking: false,
            art_pending: HashSet::new(),
            glyphs: HashMap::new(),
            action_pressed: None,
            history: History::load(),
            sizes: Sizes::load(),
            measured: HashMap::new(),
            measuring: false,
            // Coming back to the window (e.g. after playing): re-sort so the
            // game just played is first.
            opened_place: None,
            window_save: None,
            _subscriptions: vec![
                // Remember where the user puts the window and how big it is.
                cx.observe_window_bounds(window, |app, window, cx| app.remember_window_place(window, cx)),
                // Follow Windows switching between light and dark.
                cx.observe_window_appearance(window, |app, window, cx| {
                    app.apply_theme(window, cx);
                    cx.notify();
                }),
                cx.observe_window_activation(window, |app, window, cx| {
                    app.active = window.is_window_active();
                    if app.active {
                        app.resort(cx);
                        app.check_for_changes(cx);
                    }
                }),
            ],
        };
        app.load_shortcut_icons(cx);
        app.opened_place = window_place(window);
        app.apply_theme(window, cx);
        background::set_keep_awake(!app.settings.allow_sleep);
        // Closing the window keeps the app in the tray, so pinned games keep
        // updating. Quit from the tray icon.
        if let Some(tray) = &app.tray {
            tray.set_start_with_windows(background::start_with_windows());
            let hwnd = app.hwnd;
            window.on_window_should_close(cx, move |_, _| {
                hide_window(hwnd);
                false
            });
        }
        // Last time's library, posters and all, on the very first frame; the
        // scan that follows brings it up to date.
        if let Some(games) = load_library() {
            app.games = games;
            app.sort_games();
        } else if !app.settings.add_found_games {
            app.settings.add_found_games = true;
            app.settings.save();
        }
        app.rescan(cx);
        app.watch_for_running_games(cx);
        app.watch_for_library_changes(cx);
        app.watch_tray(cx);
        app.keep_pinned_games_updated(cx);
        mulch_launcher::trace::mark("app new done");
        app
    }

    /// While the window is active, quietly re-checks which games are
    /// installed every few seconds, so installs and uninstalls show up on
    /// their own. A check is a ~0.1 s scan on a background thread.
    fn watch_for_library_changes(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LIBRARY_CHECK_INTERVAL).await;
                if this.update(cx, |app, cx| app.check_for_changes(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Scans in the background and refreshes only if the installed games
    /// changed (so nothing on screen moves otherwise).
    fn check_for_changes(&mut self, cx: &mut Context<Self>) {
        if !self.active || self.scanning || self.checking {
            return;
        }
        self.checking = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let started = std::time::Instant::now();
                    let found = scan::library_signature(&scan::scan_all(&[]).games);
                    mulch_launcher::trace::mark(&format!("library check {:?}", started.elapsed()));
                    found
                })
                .await;
            this.update(cx, |app, cx| {
                app.checking = false;
                if found != scan::library_signature(&app.games) {
                    app.rescan(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn watch_for_running_games(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PLAY_CHECK_INTERVAL).await;
                let Ok(games) = this.update(cx, |app, _| app.games.clone()) else { break };
                let running = cx
                    .background_spawn(async move {
                        let started = std::time::Instant::now();
                        let running = history::running_games(&games);
                        mulch_launcher::trace::mark(&format!("running games check {:?}", started.elapsed()));
                        running
                    })
                    .await;
                if running.is_empty() {
                    continue;
                }
                let updated = this.update(cx, |app, _| {
                    let now = history::now();
                    for id in &running {
                        app.history.record(id, now);
                    }
                    app.history.save();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Keep pinned games at the front for the separate bar.
    fn sort_games(&mut self) {
        use std::cmp::Reverse;
        match self.settings.game_sort {
            GameSort::LastPlayed => self.history.sort(&mut self.games),
            GameSort::NameDescending => self.games.sort_by_cached_key(|g| Reverse(g.name.to_lowercase())),
            order => {
                self.games.sort_by_cached_key(|g| g.name.to_lowercase());
                match order {
                    GameSort::Largest | GameSort::Smallest => {
                        self.sizes.sort_by_drive(&mut self.games, order == GameSort::Largest);
                    }
                    GameSort::Launcher => self.games.sort_by_key(|g| g.platform.label()),
                    _ => {}
                }
            }
        }
        let pinned = &self.settings.pinned;
        self.games.sort_by_key(|g| !pinned.contains(&g.id));
    }

    fn is_pinned(&self, game: &Game) -> bool {
        self.settings.pinned.contains(&game.id)
    }

    /// A row of pinned games, or a temporary drop target during the first drag.
    fn pinned_bar(&self, tiles: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let empty = tiles.is_empty();
        let heading = v_flex()
            .h(px(HEADING_HEIGHT + PINNED_NOTE_HEIGHT))
            .px(px(GRID_MARGIN_X))
            .justify_center()
            .items_start()
            .child(div().text_xl().font_bold().child("Pinned"))
            .child(div().h(px(PINNED_NOTE_HEIGHT)).text_sm().whitespace_nowrap().text_color(muted).child(PINNED_NOTE));
        let body = if empty {
            div().text_sm().text_color(muted).child("Drop here to pin").into_any_element()
        } else {
            div()
                .id("pinned-row")
                // Room inside the row (which clips) for a hovered poster's lift
                // and shadow, taken back outside so the layout stays the same.
                .p(px(PINNED_ROW_ROOM))
                .m(px(-PINNED_ROW_ROOM))
                .max_w_full()
                .flex()
                .items_start()
                .gap(px(GRID_GAP))
                .overflow_x_scroll()
                .track_scroll(&self.pinned_scroll)
                // A sideways scroll scrolls the row; an up or down scroll
                // goes on to the bar, which scrolls the library.
                .on_scroll_wheel(cx.listener(|app, event: &ScrollWheelEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    let max = f32::from(app.pinned_scroll.max_offset().x);
                    if max <= 0. || f32::from(delta.x).abs() <= f32::from(delta.y).abs() {
                        return;
                    }
                    let offset = app.pinned_scroll.offset();
                    let x = (f32::from(offset.x) + f32::from(delta.x)).clamp(-max, 0.);
                    app.pinned_scroll.set_offset(point(px(x), offset.y));
                    cx.stop_propagation();
                    cx.notify();
                }))
                .children(tiles)
                .into_any_element()
        };
        v_flex()
            .id("pinned-bar")
            .flex_shrink_0()
            // The mouse wheel scrolls the library from here too.
            .on_scroll_wheel(cx.listener(|app, event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                let max = f32::from(app.library_scroll.max_offset().y);
                let offset = app.library_scroll.offset();
                let y = (f32::from(offset.y) + f32::from(delta.y)).clamp(-max, 0.);
                app.library_scroll.set_offset(point(offset.x, px(y)));
                cx.notify();
            }))
            .pt(px(GRID_PADDING))
            .pb(px(GRID_GAP))
            .gap(px(GRID_GAP))
            .border_b_1()
            .border_color(border)
            .drag_over::<DraggedGame>(|style, _, _, cx| style.bg(with_alpha(cx.theme().foreground, 0.06)))
            .on_drop(cx.listener(|app, dragged: &DraggedGame, window, cx| {
                // The tile flies from where its poster was under the pointer.
                let from = window.mouse_position() - dragged.cursor_offset.get() - point(px(0.), px(HOVER_LIFT));
                app.pin_dropped(&dragged.id, from, window.mouse_position(), cx)
            }))
            .when(!empty, |bar| bar.child(heading))
            .child(h_flex().px(px(GRID_MARGIN_X)).justify_start().child(body))
            .into_any_element()
    }

    /// The Pinned bar collapsed, while the library is scrolled down: one
    /// small row of the pinned games' posters, which scrolls sideways (the
    /// mouse wheel scrolls it too). Click a poster to play it. A game dropped
    /// on it is pinned.
    fn pinned_strip(
        &self,
        pinned: &[&Game],
        tile_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let height = PINNED_STRIP_POSTER * COVER_ASPECT;
        let window_width = f32::from(window.viewport_size().width);
        let scroll_x = f32::from(self.pinned_strip_scroll.offset().x);
        let posters: Vec<AnyElement> = pinned
            .iter()
            .copied()
            .enumerate()
            .map(|(ix, game)| {
                let id = game.id.clone();
                let hovered = self.strip_hovered.as_deref() == Some(game.id.as_str());
                // Hovered, the poster grows to a full-size poster with all its
                // buttons, as in the library: down from its top edge and out
                // to both sides, but kept inside the grid's margins. It still covers
                // the small poster, so the pointer is on it without moving.
                let width = spring(
                    ElementId::Name(format!("strip-grow-{}", game.id).into()),
                    if hovered { tile_width } else { PINNED_STRIP_POSTER },
                    lift_spring(cx),
                    window,
                    cx,
                );
                let card = (width > PINNED_STRIP_POSTER + 0.5).then(|| {
                    let grown = ((width - PINNED_STRIP_POSTER) / (tile_width - PINNED_STRIP_POSTER)).clamp(0., 1.);
                    let to_play = game.clone();
                    let leave = id.clone();
                    let height = width * COVER_ASPECT;
                    let actions = self
                        .poster_actions(game, (width, height), window, cx)
                        .children(self.poster_size(game, cx.theme().mode.is_dark()))
                        .opacity(grown);
                    let card = div()
                        .id(ElementId::Name(format!("strip-card-{}", game.id).into()))
                        .absolute()
                        .top_0()
                        .left(px({
                            let slot = GRID_MARGIN_X + ix as f32 * (PINNED_STRIP_POSTER + PINNED_STRIP_GAP) + scroll_x;
                            let left = (slot - (width - PINNED_STRIP_POSTER) / 2.)
                                .min(window_width - GRID_MARGIN_X - width)
                                .max(GRID_MARGIN_X);
                            left - slot
                        }))
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(STRIP_RADIUS + (TILE_RADIUS - STRIP_RADIUS) * grown))
                        .overflow_hidden()
                        .bg(cx.theme().muted)
                        .shadow(poster_shadow(grown))
                        .child(artwork(game, width, &self.backdrops))
                        .child(actions)
                        .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                            if !*hovered && app.strip_hovered.as_deref() == Some(leave.as_str()) {
                                app.strip_hovered = None;
                                app.confirm_remove = None;
                                app.pressed_button = None;
                                cx.notify();
                            }
                        }))
                        // As a poster in the library: a double-click plays.
                        .on_click(cx.listener(move |app, event: &ClickEvent, window, cx| {
                            if app.action_pressed.take().is_some_and(|at| at.elapsed() < BUTTON_PRESS_WINDOW) {
                                return;
                            }
                            if event.click_count() >= 2 {
                                app.play(&to_play, window, cx);
                            }
                        }));
                    // Above the bar.
                    deferred(card).with_priority(2)
                });
                div()
                    .id(ElementId::Name(format!("strip-{}", game.id).into()))
                    .relative()
                    .flex_none()
                    .w(px(PINNED_STRIP_POSTER))
                    .h(px(height))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(STRIP_RADIUS))
                            .overflow_hidden()
                            .bg(cx.theme().muted)
                            .child(artwork(game, PINNED_STRIP_POSTER, &self.backdrops)),
                    )
                    // The card takes over the hover once it shows, and ends it.
                    .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                        if *hovered {
                            app.strip_hovered = Some(id.clone());
                            cx.notify();
                        }
                    }))
                    .children(card)
                    .into_any_element()
            })
            .collect();
        let body = div()
            .id("pinned-strip")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(PINNED_STRIP_GAP))
            .overflow_x_scroll()
            .track_scroll(&self.pinned_strip_scroll)
            // A plain mouse wheel scrolls the row sideways.
            .on_scroll_wheel(cx.listener(|app, event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                let max = f32::from(app.pinned_strip_scroll.max_offset().x);
                if max <= 0. {
                    return;
                }
                let offset = app.pinned_strip_scroll.offset();
                let x = (f32::from(offset.x) + f32::from(delta.x) + f32::from(delta.y)).clamp(-max, 0.);
                app.pinned_strip_scroll.set_offset(point(px(x), offset.y));
                cx.stop_propagation();
                cx.notify();
            }))
            .children(posters);
        // While a poster is hovered, the bar grows down with it (over the
        // library) to hold the larger card.
        let extend = spring(
            "pinned-strip-extend",
            if self.strip_hovered.is_some() { 1. } else { 0. },
            lift_spring(cx),
            window,
            cx,
        )
        .max(0.);
        // The strip is one panel over the library, which grows down as a
        // whole. In the layout, it takes only the
        // strip's height, so the library does not move.
        let background = cx.theme().background;
        // A soft shadow under it, so it sits above the library; deeper
        // while it is grown.
        let depth = 1. + extend.max(0.);
        let shadow = Some(BoxShadow {
            color: gpui_kit::black().opacity(0.1 * depth),
            offset: point(px(0.), px(4. * depth)),
            blur_radius: px(8. * depth),
            spread_radius: px(-4.),
            inset: false,
        });
        let panel = h_flex()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(PINNED_STRIP_HEIGHT + (tile_width - PINNED_STRIP_POSTER) * COVER_ASPECT * extend))
            .px(px(GRID_MARGIN_X))
            .pt(px((PINNED_STRIP_HEIGHT - PINNED_STRIP_POSTER * COVER_ASPECT) / 2.))
            .items_start()
            .bg(background)
            .border_b_1()
            .border_color(border)
            .shadow(shadow.into_iter().collect())
            .drag_over::<DraggedGame>(|style, _, _, cx| style.bg(with_alpha(cx.theme().foreground, 0.06)))
            .on_drop(cx.listener(|app, dragged: &DraggedGame, window, cx| {
                let from = window.mouse_position() - dragged.cursor_offset.get() - point(px(0.), px(HOVER_LIFT));
                app.pin_dropped(&dragged.id, from, window.mouse_position(), cx)
            }))
            .child(body);
        div()
            .relative()
            .flex_shrink_0()
            .h(px(PINNED_STRIP_HEIGHT))
            .child(deferred(panel).with_priority(1))
            .into_any_element()
    }

    /// A game dropped on the Pinned section: pins it (if it isn't already).
    /// `from`: the window position of the dropped tile.
    fn pin_dropped(&mut self, id: &str, from: Point<Pixels>, origin: Point<Pixels>, cx: &mut Context<Self>) {
        if self.settings.pinned.iter().any(|p| p == id) {
            return;
        }
        if let Some(game) = self.games.iter().find(|g| g.id == id).cloned() {
            self.tile_places.borrow_mut().dropped = Some((game.id.clone(), from));
            self.toggle_pin(&game, origin, cx);
        }
    }

    fn toggle_pin(&mut self, game: &Game, origin: Point<Pixels>, cx: &mut Context<Self>) {
        // The tiles move to their new places, and this game flies to its
        // place. Without animations, they are at once in their new places.
        self.moves += 1;
        self.flight = (!cx.reduce_motion()).then(|| game.id.clone());
        if let Some(ix) = self.settings.pinned.iter().position(|id| *id == game.id) {
            self.settings.pinned.remove(ix);
            self.update_status.remove(&game.id);
            self.just_pinned.remove(&game.id);
        } else {
            self.settings.pinned.push(game.id.clone());
            self.scroll_to_pinned = Some(game.id.clone());
            self.update_status.insert(game.id.clone(), Status::Checking);
            self.just_pinned.insert(game.id.clone(), origin);
        }
        self.settings.save();
        self.sort_games();
        self.check_updates(cx);
        cx.notify();
    }

    /// Answers the tray icon, and another copy of the app asking this one to show itself.
    fn watch_tray(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TRAY_POLL_INTERVAL).await;
                let alive = this.update(cx, |app, cx| {
                    let mut commands = app.tray.as_ref().map(Tray::poll).unwrap_or_default();
                    if background::show_requested() {
                        commands.push(TrayCommand::Show);
                    }
                    for command in commands {
                        match command {
                            TrayCommand::Show => {
                                // The window opens again: the tiles come in again.
                                if show_window(app.hwnd) {
                                    app.entrance = (app.entrance.0 + 1, std::time::Instant::now());
                                    cx.notify();
                                }
                            }
                            TrayCommand::Quit => cx.quit(),
                            TrayCommand::ToggleStartWithWindows => app.toggle_start_with_windows(),
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn toggle_start_with_windows(&mut self) {
        self.set_start_with_windows(!background::start_with_windows());
    }

    fn set_start_with_windows(&mut self, wanted: bool) {
        let result = background::set_start_with_windows(wanted);
        self.starts_with_windows = background::start_with_windows();
        if let Some(tray) = &self.tray {
            tray.set_start_with_windows(self.starts_with_windows);
        }
        if let Some(Popup::Settings { startup_error }) = self.popups.front_mut() {
            *startup_error = result.err().map(|why| format!("Couldn't change Start with Windows: {why}"));
        } else if let Err(why) = result {
            show_window(self.hwnd);
            message_box("Couldn't change Start with Windows", &why);
        }
    }

    /// Every minute (and at once when a game is pinned or unpinned), makes
    /// sure each pinned game's launcher will update it, and shows how far it is.
    fn keep_pinned_games_updated(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(updates::CHECK_INTERVAL).await;
                if this.update(cx, |app, cx| app.check_updates(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        // The launchers aren't known until the first scan is done (which checks then).
        if self.launchers.is_empty() && self.scanning {
            return;
        }
        if self.checking_updates {
            self.recheck_updates = true;
            return;
        }
        // Also runs with nothing pinned, to put back Steam settings of games just unpinned.
        let pinned: Vec<Game> = self.games.iter().filter(|g| self.is_pinned(g)).cloned().collect();
        // The pinned ids too: a pinned game missing from this scan keeps its settings.
        let pinned_ids = self.settings.pinned.clone();
        let launchers = self.launchers.clone();
        self.checking_updates = true;
        let updater = self.updater.clone();
        cx.spawn(async move |this, cx| {
            let statuses = cx
                .background_spawn(async move {
                    // A failed check must never take the app down with it.
                    let check = std::panic::AssertUnwindSafe(|| {
                        let mut updater = updater.lock().unwrap_or_else(|e| e.into_inner());
                        updater.check(&pinned, &pinned_ids, &launchers)
                    });
                    std::panic::catch_unwind(check).unwrap_or_default()
                })
                .await;
            this.update(cx, |app, cx| {
                app.checking_updates = false;
                // Only games still pinned.
                app.update_status = statuses.into_iter().filter(|(id, _)| app.settings.pinned.contains(id)).collect();
                for (id, status) in &app.update_status {
                    mulch_launcher::trace::mark(&format!("status {id}: {}", status.label()));
                }
                app.ask_to_restart_launchers();
                if let Some(tray) = &app.tray {
                    tray.set_tooltip(&app.tray_tooltip());
                }
                if std::mem::take(&mut app.recheck_updates) {
                    app.check_updates(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// For each game just pinned that has its first status: if its launcher's
    /// auto update is off, and MulchLauncher can turn it on only while that
    /// launcher is closed, asks the user to restart the launcher.
    fn ask_to_restart_launchers(&mut self) {
        let answered: Vec<String> =
            self.just_pinned.keys().filter(|id| self.update_status.contains_key(*id)).cloned().collect();
        for id in answered {
            let Some(origin) = self.just_pinned.remove(&id) else { continue };
            let Some(&Status::AutoUpdateOff(launcher)) = self.update_status.get(&id) else { continue };
            let Some(game) = self.games.iter().find(|g| g.id == id) else { continue };
            if matches!(game.platform, Platform::Epic | Platform::Ubisoft | Platform::BattleNet) {
                self.popups.push_back(Popup::Restart {
                    origin,
                    game: game.name.clone(),
                    launcher,
                    platform: game.platform,
                });
            }
        }
    }

    /// The user agreed to restart the launcher for `platform`: closes it,
    /// turns on its auto update and starts it again, off the UI thread.
    fn restart_launcher(&mut self, platform: Platform, origin: Point<Pixels>, cx: &mut Context<Self>) {
        let name = self.launchers.iter().find(|l| l.platform == Some(platform)).map_or("the launcher", |l| l.name);
        let games: Vec<Game> = self.games.iter().filter(|g| g.platform == platform).cloned().collect();
        let pinned: Vec<Game> = self.games.iter().filter(|g| self.is_pinned(g)).cloned().collect();
        let pinned_ids = self.settings.pinned.clone();
        let launchers = self.launchers.clone();
        for game in games.iter().filter(|g| pinned_ids.contains(&g.id)) {
            self.update_status.insert(game.id.clone(), Status::StartingLauncher(name));
        }
        cx.notify();
        let updater = self.updater.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let restart = std::panic::AssertUnwindSafe(|| {
                        let mut updater = updater.lock().unwrap_or_else(|e| e.into_inner());
                        updater.restart_launcher(platform, &games, &pinned, &pinned_ids, &launchers)
                    });
                    std::panic::catch_unwind(restart).unwrap_or_else(|_| Err("an error occurred".into()))
                })
                .await;
            this.update(cx, |app, cx| {
                match result {
                    Ok(statuses) => {
                        app.update_status =
                            statuses.into_iter().filter(|(id, _)| app.settings.pinned.contains(id)).collect();
                        if let Some(tray) = &app.tray {
                            tray.set_tooltip(&app.tray_tooltip());
                        }
                    }
                    Err(why) => {
                        app.check_updates(cx);
                        app.popups
                            .push_back(Popup::Error { origin, message: format!("Couldn't restart {name}: {why}") });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The tray icon's tooltip: the app's name and any pinned game updating.
    fn tray_tooltip(&self) -> String {
        let mut text = APP_NAME.to_string();
        for game in self.games.iter().filter(|g| self.is_pinned(g)) {
            if let Some(status) = self.update_status.get(&game.id).filter(|s| s.is_busy()) {
                text.push_str(&format!("\n{}: {}", game.name, status.short()));
            }
        }
        // Windows cuts tray tooltips at 127 characters.
        text.chars().take(127).collect()
    }

    /// Refresh play history before applying the selected order.
    fn resort(&mut self, cx: &mut Context<Self>) {
        self.history.refresh_windows_record();
        self.sort_games();
        cx.notify();
    }

    /// Scans on a background thread so the window opens instantly, then
    /// fills in icons (slower on first run) as a second step.
    fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            self.rescan_requested = true;
            return;
        }
        self.scanning = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { scan::scan_all(&[]) }).await;
            let Ok((mut games, mut launchers)) = this.update(cx, |app, cx| {
                let applied = app.apply(result, cx);
                if app.settings.add_found_games && !app.adding_found_games {
                    app.add_found_games_in_background(cx);
                }
                applied
            }) else {
                return;
            };

            let (mut games, launchers) = cx
                .background_spawn(async move {
                    art::fill_missing(&mut games);
                    art::fill_launchers(&mut launchers);
                    (games, launchers)
                })
                .await;
            this.update(cx, |app, cx| app.apply_art(games.clone(), launchers.clone(), cx)).ok();

            // Posters for games whose launcher keeps none on disk: cached after
            // the first run, fetched online otherwise, so they arrive last.
            let games = cx
                .background_spawn(async move {
                    if !games.is_empty() {
                        posters::fill_missing(&mut games);
                    }
                    games
                })
                .await;
            this.update(cx, |app, cx| {
                app.art_pending.clear();
                app.apply_art(games, launchers, cx);
                app.scanning = false;
                if std::mem::take(&mut app.rescan_requested) {
                    app.rescan(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply(&mut self, mut result: ScanResult, cx: &mut Context<Self>) -> (Vec<Game>, Vec<Launcher>) {
        mulch_launcher::trace::mark("scan applied");
        // Keep the art already showing (icons and downloaded posters arrive
        // after the scan), so a rescan doesn't blank every tile for a moment.
        let wanted = scan::prepare_artwork_refresh(&mut result.games, &self.games, !self.artwork_initialized);
        self.artwork_initialized = true;
        let shown_icons: HashMap<&str, PathBuf> = self
            .launchers
            .iter()
            .chain(&self.social)
            .filter_map(|launcher| Some((launcher.name, launcher.icon.clone()?)))
            .collect();
        let mut wanted_launchers = Vec::new();
        for launcher in result.launchers.iter_mut().chain(&mut result.social) {
            if let Some(icon) = shown_icons.get(launcher.name) {
                launcher.icon = Some(icon.clone());
            } else {
                wanted_launchers.push(launcher.clone());
            }
        }
        self.games = result.games;
        self.measure_sizes(cx);
        // So Show in Xbox app opens at once when clicked.
        launch::look_up_xbox_pages(
            self.games
                .iter()
                .filter_map(|g| match &g.show_in_launcher {
                    Some(Action::XboxAppPage(name)) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
        );
        // Only games with nothing to show yet (new ones) wait for their art;
        // everything already showing stays exactly as it is.
        self.art_pending = wanted.iter().filter(|g| g.art.is_none()).map(|g| g.id.clone()).collect();
        self.sort_games();
        self.launchers = result.launchers;
        // Launchers with the most games first; ties alphabetical.
        let games_on =
            |launcher: &Launcher| self.games.iter().filter(|g| Some(g.platform) == launcher.platform).count();
        let mut launchers = std::mem::take(&mut self.launchers);
        launchers.sort_by_cached_key(|l| (std::cmp::Reverse(games_on(l)), l.name.to_lowercase()));
        self.launchers = launchers;
        self.social = result.social;
        self.confirm_remove = None;
        self.check_updates(cx);
        cx.notify();
        (wanted, wanted_launchers)
    }

    /// Measures, one at a time in the background, the size of each game not
    /// yet measured this run, most recently played first; each shows as soon
    /// as it's known.
    fn measure_sizes(&mut self, cx: &mut Context<Self>) {
        if self.measuring {
            return;
        }
        self.measuring = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |app, _| {
                    app.games
                        .iter()
                        .find(|g| app.measured.get(&g.id) != Some(&g.install_dir))
                        .map(|g| (g.id.clone(), g.install_dir.clone(), sizes::folder(g, &app.games)))
                });
                let Ok(next) = next else { return };
                let Some((id, install_dir, folder)) = next else { break };
                let bytes = cx.background_spawn(async move { folder.as_deref().and_then(sizes::measure) }).await;
                let updated = this.update(cx, |app, cx| {
                    // A move during measurement invalidates the old result.
                    if !app.games.iter().any(|g| g.id == id && g.install_dir == install_dir) {
                        return;
                    }
                    app.measured.insert(id.clone(), install_dir);
                    if app.sizes.get(&id) != bytes {
                        app.sizes.set(&id, bytes);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
            this.update(cx, |app, cx| {
                if matches!(app.settings.game_sort, GameSort::Largest | GameSort::Smallest) {
                    app.sort_games();
                    cx.notify();
                }
                app.measuring = false;
                app.sizes.save();
            })
            .ok();
        })
        .detach();
    }

    fn play(&mut self, game: &Game, window: &mut Window, cx: &mut Context<Self>) {
        run_action(&game.launch, &game.name, window, cx);
        self.history.record(&game.id, history::now());
        self.history.save();
        cx.notify();
    }

    /// A glass button that springs a little larger when the mouse is on it,
    /// and a little smaller while it is pressed. Its slot keeps one size, so
    /// nothing around it moves.
    #[allow(clippy::too_many_arguments)]
    fn glass(
        &self,
        game_id: &str,
        which: impl Into<ElementId>,
        content: AnyElement,
        size: f32,
        danger: bool,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let which: ElementId = which.into();
        let key = format!("{game_id}/{which}");
        let scale = if self.pressed_button.as_ref() == Some(&key) {
            BUTTON_PRESSED_SCALE
        } else if self.hovered_button.as_ref() == Some(&key) {
            BUTTON_HOVERED_SCALE
        } else {
            1.
        };
        let shown = spring(ElementId::Name(format!("glass-{key}").into()), size * scale, button_spring(cx), window, cx);
        let (on_hover, on_down) = (key.clone(), key);
        glass_button(which, content, shown, danger, dark)
            .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                if *hovered {
                    app.hovered_button = Some(on_hover.clone());
                } else if app.hovered_button.as_ref() == Some(&on_hover) {
                    app.hovered_button = None;
                    app.pressed_button = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, _, _, cx| {
                    app.pressed_button = Some(on_down.clone());
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _, _, cx| {
                    app.pressed_button = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|app, _, _, cx| {
                    app.pressed_button = None;
                    cx.notify();
                }),
            )
    }

    /// Buttons over a hovered poster: Play, big, centred; below it Show in its
    /// launcher (one per launcher that has it), or for games the user added,
    /// Open in File Explorer and Remove from MulchLauncher (which asks again
    /// first, and leaves the game itself installed).
    fn poster_actions(&self, game: &Game, size: (f32, f32), window: &mut Window, cx: &mut Context<Self>) -> Div {
        let dark = cx.theme().mode.is_dark();
        let mut actions: Vec<AnyElement> = Vec::new();
        // One button per launcher that has the game (usually one; a game two
        // launchers installed gets a smaller button for each, side by side).
        let copies: Vec<(Platform, Action)> = std::iter::once((game.platform, game.show_in_launcher.clone()))
            .chain(game.other_copies.iter().cloned())
            .filter_map(|(platform, show)| Some((platform, show?)))
            .collect();
        let button_size = if copies.len() > 1 { GLASS_SMALL_BUTTON } else { GLASS_BUTTON };
        for (ix, (platform, show)) in copies.into_iter().enumerate() {
            // EA, Epic and Rockstar have no link to one game's page: their
            // button only opens the launcher (or its library).
            let show_tip = match platform {
                Platform::Ea | Platform::Epic | Platform::Rockstar => format!("Open {}", platform.label()),
                _ => format!("Show in {}", launcher_name(platform)),
            };
            let name = game.name.clone();
            // The launcher's own logo, as a glyph in the button's ink.
            let glyph =
                self.glyphs.get(&platform).map(|(on_dark, on_light)| if dark { on_dark } else { on_light }.clone());
            let content = match glyph {
                Some(glyph) => img(glyph)
                    .size(px(fitted(button_size, GLYPH_FILL)))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => Icon::new(IconName::ExternalLink).size(px(fitted(button_size, ICON_FILL))).into_any_element(),
            };
            let button = self
                .glass(&game.id, ("show-launcher", ix), content, button_size, false, dark, window, cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |app, _, window, cx| {
                        app.action_pressed = Some(std::time::Instant::now());
                        run_action(&show, &name, window, cx);
                    }),
                );
            actions.push(glass_slot(button_size, with_tooltip(button, show_tip)).into_any_element());
        }
        if actions.is_empty()
            && let (Platform::Manual, Action::Exe { path, .. }) = (game.platform, &game.launch)
        {
            // Two buttons side by side, small like a game's launcher buttons.
            let button_size = GLASS_SMALL_BUTTON;
            let exe = path.clone();
            let name = game.name.clone();
            let folder = self
                .glass(
                    &game.id,
                    "open-folder",
                    Icon::empty()
                        .path("mulch/folder-open.svg")
                        .size(px(fitted(button_size, ICON_FILL)))
                        .into_any_element(),
                    button_size,
                    false,
                    dark,
                    window,
                    cx,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |app, _, window, cx| {
                        app.action_pressed = Some(std::time::Instant::now());
                        if let Err(err) = launch::show_in_folder(&exe) {
                            let message = format!("Couldn't open {name}'s folder: {err}");
                            app.popups.push_back(Popup::Error { origin: window.mouse_position(), message });
                            cx.notify();
                        }
                    }),
                );
            actions.push(glass_slot(button_size, with_tooltip(folder, "Open in File Explorer")).into_any_element());

            let exe = path.clone();
            let id = game.id.clone();
            let confirming = self.confirm_remove.as_deref() == Some(game.id.as_str());
            let button = self
                .glass(
                    &game.id,
                    "remove",
                    icon_content(IconName::Close, button_size),
                    button_size,
                    confirming,
                    dark,
                    window,
                    cx,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |app, _, _, cx| {
                        app.action_pressed = Some(std::time::Instant::now());
                        if app.confirm_remove.as_deref() == Some(id.as_str()) {
                            app.confirm_remove = None;
                            app.remove_manual(exe.clone(), cx);
                        } else {
                            app.confirm_remove = Some(id.clone());
                            cx.notify();
                        }
                    }),
                );
            let tip = if confirming {
                "Click again to remove from MulchLauncher"
            } else {
                "Remove from MulchLauncher\nThe game stays installed"
            };
            actions.push(glass_slot(button_size, with_tooltip(button, tip)).into_any_element());
        }

        // Below the top row (uninstall, size and pin): Play, big, then the
        // launcher buttons' row, with the same space above, between and
        // below them.
        let (width, height) = size;
        let half = GLASS_PLAY_BUTTON / 2.;
        let top_row_end = PIN_INSET + PIN_BUTTON;
        let space = ((height - PIN_INSET - top_row_end - GLASS_PLAY_BUTTON - GLASS_BUTTON) / 3.).max(0.);
        let row_bottom = PIN_INSET + space;
        let (x, y) = (width / 2., top_row_end + space + half);
        let g = game.clone();
        let play = self
            .glass(
                &game.id,
                "play",
                Icon::empty()
                    .path("mulch/play-filled.svg")
                    .size(px(fitted(GLASS_PLAY_BUTTON, ICON_FILL)))
                    .into_any_element(),
                GLASS_PLAY_BUTTON,
                false,
                dark,
                window,
                cx,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, _, window, cx| {
                    app.action_pressed = Some(std::time::Instant::now());
                    app.play(&g, window, cx);
                }),
            );
        let play =
            glass_slot(GLASS_PLAY_BUTTON, with_tooltip(play, "Play")).absolute().left(px(x - half)).top(px(y - half));

        // Pin or unpin, small, in the top right corner. A pinned game's
        // tooltip also says where it is with its updates.
        let pinned = self.is_pinned(game);
        let pin_icon = if pinned { "mulch/pin-filled.svg" } else { "mulch/pin.svg" };
        let to_pin = game.clone();
        let pin = self
            .glass(
                &game.id,
                "pin",
                Icon::empty().path(pin_icon).size(px(fitted(PIN_BUTTON, ICON_FILL))).into_any_element(),
                PIN_BUTTON,
                false,
                dark,
                window,
                cx,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, _, window, cx| {
                    app.action_pressed = Some(std::time::Instant::now());
                    app.toggle_pin(&to_pin, window.mouse_position(), cx);
                }),
            );
        let pin_tip = match (pinned, self.update_status.get(&game.id)) {
            (true, Some(status)) => format!("Unpin\n{}", status_lines(status)),
            (true, None) => "Unpin".to_string(),
            (false, _) => match game.platform {
                Platform::Steam => "Pin for priority updates\nSteam will update this game before others.".to_string(),
                Platform::Xbox => "Pin for priority updates\nMulchLauncher will ask the Microsoft Store\nto update this game when it's closed.".to_string(),
                Platform::Manual => "Pin to the top\nYou'll still need to update this game yourself.".to_string(),
                platform => format!("Pin for priority updates\nMulchLauncher keeps {} running\nin the background to update this game.", launcher_name(platform)),
            },
        };
        let pin = glass_slot(PIN_BUTTON, with_tooltip(pin, pin_tip)).absolute().top(px(PIN_INSET)).right(px(PIN_INSET));

        // Uninstall, small, in the top left corner (below the update badge
        // when it shows there).
        let trash = game.uninstall.clone().map(|uninstall| {
            // A registry uninstaller takes precedence over a link to the launcher's library.
            let in_launcher = matches!(game.platform, Platform::Epic | Platform::Xbox)
                && !matches!(uninstall, Action::ShellCommand(_));
            let name = game.name.clone();
            let button = self
                .glass(
                    &game.id,
                    "uninstall",
                    Icon::empty().path("mulch/trash.svg").size(px(fitted(PIN_BUTTON, ICON_FILL))).into_any_element(),
                    PIN_BUTTON,
                    false,
                    dark,
                    window,
                    cx,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |app, _, window, cx| {
                        app.action_pressed = Some(std::time::Instant::now());
                        if in_launcher {
                            run_action(&uninstall, &name, window, cx);
                        } else {
                            app.popups.push_back(Popup::Uninstall {
                                origin: window.mouse_position(),
                                action: uninstall.clone(),
                                game: name.clone(),
                            });
                            cx.notify();
                        }
                    }),
                );
            let tip = if in_launcher {
                format!("Uninstall in {}", launcher_name(game.platform))
            } else {
                "Uninstall".to_string()
            };
            let busy = self.update_status.get(&game.id).is_some_and(|s| s.is_busy()) && pinned;
            let top = if busy { PIN_INSET + CORNER_BADGE + PIN_INSET / 2. } else { PIN_INSET };
            let button = if matches!(self.popups.front(), Some(Popup::Uninstall { .. })) {
                button
            } else {
                with_tooltip(button, tip)
            };
            glass_slot(PIN_BUTTON, button).absolute().top(px(top)).left(px(PIN_INSET))
        });

        div().absolute().top_0().left_0().size_full().child(play).child(pin).children(trash).child(
            h_flex().absolute().left_0().right_0().bottom(px(row_bottom)).justify_center().gap_2().children(actions),
        )
    }

    fn poster_size(&self, game: &Game, dark: bool) -> Option<Div> {
        // How much disk the game takes, once it's been measured: top centre.
        self.sizes.get(&game.id).map(|bytes| {
            h_flex()
                .absolute()
                .left_0()
                .right_0()
                .top(px(PIN_INSET))
                .justify_center()
                .child(size_pill(sizes::pill_label(game.install_dir.as_deref(), bytes), dark))
        })
    }

    fn apply_art(&mut self, games: Vec<Game>, launchers: Vec<Launcher>, cx: &mut Context<Self>) {
        // Icons may have been added or replaced with trimmed copies.
        let game_art: HashMap<String, Art> = games.into_iter().filter_map(|g| Some((g.id, g.art?))).collect();
        for game in &mut self.games {
            if let Some(art) = game_art.get(&game.id) {
                if !matches!(game.art, Some(Art::Cover(_))) || matches!(art, Art::Cover(_)) {
                    game.art = Some(art.clone());
                }
            }
        }
        let launcher_icons: HashMap<&str, PathBuf> =
            launchers.into_iter().filter_map(|l| Some((l.name, l.icon?))).collect();
        for launcher in self.launchers.iter_mut().chain(&mut self.social) {
            if let Some(icon) = launcher_icons.get(launcher.name) {
                launcher.icon = Some(icon.clone());
            }
        }
        self.make_glyphs(cx);
        self.size_icons(cx);
        self.make_backdrops(cx);
        save_library(self.games.clone());
        cx.notify();
    }

    /// Resamples launcher icons to exactly their size on screen, in the
    /// background (drawn scaled, they look soft and jagged).
    fn size_icons(&mut self, cx: &mut Context<Self>) {
        let size = (LAUNCHER_ICON * self.icon_scale).round() as u32;
        let wanted: Vec<PathBuf> = self
            .launchers
            .iter()
            .chain(&self.social)
            .filter_map(|l| l.icon.clone())
            .chain(self.settings.toolbar.paths().filter_map(|p| self.shortcut_icons.get(&p).cloned()))
            .filter(|icon| !self.sized_icons.contains_key(icon))
            .collect();
        if wanted.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|icon| Some((icon.clone(), art::sized(&icon, size)?)))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |app, cx| {
                app.sized_icons.extend(made);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes poster backdrops from the icons of games that have no poster, in
    /// the background.
    fn make_backdrops(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<PathBuf> = self
            .games
            .iter()
            .filter_map(|g| match &g.art {
                Some(Art::Icon(icon) | Art::Cover(icon)) if !self.backdrops.contains_key(icon) => Some(icon.clone()),
                _ => None,
            })
            .collect();
        let covers: HashSet<PathBuf> = self
            .games
            .iter()
            .filter_map(|g| match &g.art {
                Some(Art::Cover(p)) => Some(p.clone()),
                _ => None,
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|file| {
                            let made = if covers.contains(&file) {
                                art::cover_2x3(&file)?
                            } else {
                                art::backdrop(&file, ICON_SHARE)?
                            };
                            Some((file, made))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |app, cx| {
                app.backdrops.extend(made);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes one-colour glyphs of the launchers' icons, in the background.
    fn make_glyphs(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(Platform, PathBuf)> = self
            .launchers
            .iter()
            .filter_map(|l| Some((l.platform?, l.icon.clone()?)))
            .filter(|(platform, _)| !self.glyphs.contains_key(platform))
            .collect();
        if wanted.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|(platform, icon)| {
                            Some((platform, (art::glyph(&icon, GLYPH_ON_DARK)?, art::glyph(&icon, GLYPH_ON_LIGHT)?)))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |app, cx| {
                app.glyphs.extend(made);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens "Add game manually" and starts looking for games on this PC
    /// that no launcher knows about.
    fn open_add_panel(&mut self, anchor_x: Pixels, cx: &mut Context<Self>) {
        self.popups.push_back(Popup::Add(AddPanel { anchor_x, suggestions: None, selected: HashSet::new() }));
        cx.notify();
        let known = scan::known_folders(&self.games, self.launchers.iter().chain(&self.social));
        cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move { mulch_discover::find_games(&known) }).await;
            this.update(cx, |app, cx| {
                if let Some(Popup::Add(panel)) = app.popups.front_mut() {
                    panel.selected = found.iter().map(|s| s.exe.clone()).collect();
                    panel.suggestions = Some(found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds every program on this PC that looks like a game and no launcher
    /// knows about, without asking: done once, for a new user's library
    /// (and again next start if it didn't finish).
    fn add_found_games_in_background(&mut self, cx: &mut Context<Self>) {
        self.adding_found_games = true;
        let known = scan::known_folders(&self.games, self.launchers.iter().chain(&self.social));
        cx.spawn(async move |this, cx| {
            let (added, saved) = cx
                .background_spawn(async move {
                    let (mut added, mut saved) = (false, true);
                    for suggestion in mulch_discover::find_games(&known) {
                        match manual::add_named(&suggestion.exe, suggestion.name) {
                            Ok(new) => added |= new,
                            Err(_) => saved = false,
                        }
                    }
                    (added, saved)
                })
                .await;
            this.update(cx, |app, cx| {
                app.adding_found_games = false;
                if saved {
                    app.settings.add_found_games = false;
                    app.settings.save();
                }
                if added {
                    app.rescan(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn close_popup(&mut self, cx: &mut Context<Self>) -> Option<Popup> {
        self.app_picker = None;
        self.confirm_shortcut = None;
        self.shortcut_error = None;
        self.popup_focus = None;
        cx.notify();
        self.popups.pop_front()
    }

    fn toggle_suggestion(&mut self, exe: PathBuf, cx: &mut Context<Self>) {
        if let Some(Popup::Add(panel)) = self.popups.front_mut() {
            if !panel.selected.remove(&exe) {
                panel.selected.insert(exe);
            }
            cx.notify();
        }
    }

    fn add_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Popup::Add(panel)) = self.close_popup(cx) else { return };
        for suggestion in panel.suggestions.unwrap_or_default() {
            if panel.selected.contains(&suggestion.exe) {
                let _ = manual::add_named(&suggestion.exe, suggestion.name);
            }
        }
        self.rescan(cx);
    }

    /// Picks executables with the file picker.
    fn browse_for_games(&mut self, cx: &mut Context<Self>) {
        self.close_popup(cx);
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add game".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            for path in paths {
                let _ = manual::add(&path);
            }
            this.update(cx, |app, cx| app.rescan(cx)).ok();
        })
        .detach();
    }

    /// Removes a game added by hand.
    fn remove_manual(&mut self, exe: PathBuf, cx: &mut Context<Self>) {
        let id = self
            .games
            .iter()
            .find(|g| matches!(&g.launch, Action::Exe { path, .. } if *path == exe))
            .map(|g| g.id.clone());
        if let Some(id) = id {
            self.games.retain(|g| g.id != id);
        }
        let _ = manual::remove(&exe);
        self.rescan(cx);
        cx.notify();
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        // The window's own background, with a line under it.
        TitleBar::new()
            .bg(gpui_kit::transparent_black())
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_1()
                    .justify_center()
                    // Balances the window controls on the right, so the name
                    // sits in the middle of the window.
                    .pl(px(WINDOW_CONTROLS_WIDTH))
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(APP_NAME),
            )
            .into_any_element()
    }

    fn reset_library(&mut self, cx: &mut Context<Self>) {
        self.hovered_tile = None;
        self.library_scroll.set_offset(Point::default());
        self.pinned_scroll.set_offset(Point::default());
        self.pinned_strip_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compact_search_open = false;
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        window.blur(cx);
        self.reset_library(cx);
    }

    fn top_bar(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        // Reserve room for the open search field so typing never hides the labels.
        let compact = width < px(640.);
        let button = |id: &'static str, icon: Icon, label: &'static str| {
            Button::new(id)
                .ghost()
                .h(px(LAUNCHER_SIZE))
                .flex_shrink_0()
                .when(compact, |b| b.w(px(LAUNCHER_SIZE)).tooltip(label))
                .child(h_flex().gap_2().child(icon.size(px(BAR_ICON))).when(!compact, |row| row.child(label)))
        };
        let add = button("add-game", Icon::new(IconName::Plus), "Add game")
            .on_click(cx.listener(|app, event: &ClickEvent, _, cx| app.open_add_panel(event.position().x, cx)));
        let settings = button("settings", Icon::empty().path("mulch/settings.svg"), "Settings").on_click(cx.listener(
            |app, _, _, cx| {
                app.popups.push_back(Popup::Settings { startup_error: None });
                cx.notify();
            },
        ));
        let theme = cx.theme();
        let (background, border) = (theme.background, theme.border);
        let owner = cx.entity().downgrade();
        let selected = self.settings.game_sort;
        let sort = button("sort-games", Icon::empty().path("mulch/sort.svg"), "Sort").dropdown_menu_with_anchor(
            Anchor::TopLeft,
            move |mut menu, _, _| {
                for (order, label) in [
                    (GameSort::LastPlayed, "Last played"),
                    (GameSort::Name, "Title (A\u{2013}Z)"),
                    (GameSort::NameDescending, "Title (Z\u{2013}A)"),
                    (GameSort::Largest, "Size (largest first)"),
                    (GameSort::Smallest, "Size (smallest first)"),
                    (GameSort::Launcher, "Launcher"),
                ] {
                    let owner = owner.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(selected == order).on_click(move |_, _, cx| {
                        owner
                            .update(cx, |app, cx| {
                                app.settings.game_sort = order;
                                app.settings.save();
                                app.sort_games();
                                app.reset_library(cx);
                            })
                            .ok();
                    }));
                }
                menu
            },
        );
        let has_query = !self.search.read(cx).value().is_empty();
        let search = if !compact || self.compact_search_open || has_query {
            let close = Button::new("close-search")
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tooltip(if compact { "Close search" } else { "Clear search" })
                .on_click(cx.listener(|app, _, window, cx| app.clear_search(window, cx)));
            div()
                .w(px(240.))
                .min_w_0()
                .child(
                    Input::new(&self.search)
                        // Leave the full line height available for descenders.
                        .py_1()
                        .prefix(Icon::new(IconName::Search))
                        .when(compact || has_query, |field| field.suffix(close)),
                )
                .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        app.clear_search(window, cx);
                    }
                }))
                .into_any_element()
        } else {
            button("search-games", Icon::new(IconName::Search), "Search")
                .on_click(cx.listener(|app, _, window, cx| {
                    app.compact_search_open = true;
                    app.search.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                }))
                .into_any_element()
        };
        let bar = h_flex()
            .size_full()
            .bg(background)
            .border_b_1()
            .border_color(border)
            .px(px(GRID_MARGIN_X))
            .gap_2()
            .items_center()
            .child(settings)
            .child(add)
            .child(div().flex_1())
            .child(sort)
            .child(search);
        let bar = deferred(bar).with_priority(2);
        div().h(px(TOOLBAR_HEIGHT)).flex_shrink_0().child(bar).into_any_element()
    }

    fn bottom_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let bar = h_flex()
            .size_full()
            .bg(cx.theme().background)
            .border_t_1()
            .border_color(cx.theme().border)
            .px(px(GRID_MARGIN_X))
            .justify_center()
            .child(self.launcher_row(cx));
        div().h(px(TOOLBAR_HEIGHT)).flex_shrink_0().child(deferred(bar).with_priority(2)).into_any_element()
    }

    /// Applies the chosen theme (for "same as Windows", whichever Windows is using).
    fn apply_theme(&self, window: &mut Window, cx: &mut Context<Self>) {
        Theme::change(theme_mode(self.settings.theme, window.appearance()), Some(window), cx);
        finish_theme(cx);
    }

    fn set_theme(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        self.settings.theme = choice;
        self.settings.save();
        Theme::change(theme_mode(choice, cx.window_appearance()), None, cx);
        finish_theme(cx);
        cx.refresh_windows();
    }

    /// Saves the window's place and size in the settings, half a second after
    /// the last change, so a drag writes the file once.
    fn remember_window_place(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(place) = window_place(window) else { return };
        if self.settings.window == Some(place) {
            return;
        }
        // Gpui reports the place it opened the window at: that is not a change.
        if self.settings.window.is_none() && self.opened_place.is_some_and(|opened| same_place(opened, place)) {
            return;
        }
        self.settings.window = Some(place);
        self.window_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            let _ = this.update(cx, |app, _| app.settings.save());
        }));
    }

    /// Refresh icons on DPI changes and install the resize hook once.
    fn update_window_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        if scale != self.icon_scale {
            // A different display scale: make the icons again at the new size.
            self.icon_scale = scale;
            self.sized_icons.clear();
            self.size_icons(cx);
        }
        if !self.size_hook_installed {
            self.hwnd = self.hwnd.or_else(|| native_window(window));
            if let Some(hwnd) = self.hwnd {
                crate::window_size::install(hwnd, GRID_MARGIN_X * 2.);
                self.size_hook_installed = true;
            }
        }
    }

    /// "Add game manually": games found on this PC, ticked, plus a file picker
    /// for anything it missed.
    fn add_panel(&self, panel: &AddPanel, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let has_suggestions = panel.suggestions.as_ref().is_some_and(|games| !games.is_empty());
        let body = match &panel.suggestions {
            None => h_flex()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Spinner::new().small().color(muted))
                .child("Looking for games outside your launchers…")
                .into_any_element(),
            Some(found) if found.is_empty() => div()
                .text_sm()
                .text_color(muted)
                .child("No other games found. Browse to select a game's .exe file.")
                .into_any_element(),
            Some(found) => v_flex()
                .id("suggestions")
                .max_h(px((f32::from(window.viewport_size().height - TITLE_BAR_HEIGHT) - TOOLBAR_HEIGHT - 164.)
                    .clamp(64., 320.)))
                .overflow_y_scroll()
                .children(found.iter().enumerate().map(|(ix, suggestion)| {
                    let exe = suggestion.exe.clone();
                    let path = exe.display().to_string();
                    let detail = format!("{path}\nLooks like a game: {}", suggestion.reason);
                    with_tooltip(
                        div().id(("suggestion", ix)).rounded_md().hover(|s| s.bg(cx.theme().list_hover)).child(
                            Checkbox::new(("game-check", ix))
                                .w_full()
                                .p_2()
                                .checked(panel.selected.contains(&exe))
                                .label(suggestion.name.clone())
                                .child(div().text_xs().text_color(muted).truncate().child(path))
                                .on_change(cx.listener(move |app, _, _, cx| app.toggle_suggestion(exe.clone(), cx))),
                        ),
                        detail,
                    )
                }))
                .into_any_element(),
        };

        popup_card(px(480.).min(window.viewport_size().width - px(GRID_MARGIN_X * 2.)), cx)
            .child(self.panel_header("Add a game", cx))
            .child(body)
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("add-browse")
                            .label("Browse…")
                            .when(has_suggestions, |button| button.outline())
                            .when(!has_suggestions, |button| button.primary())
                            .on_click(cx.listener(|app, _, _, cx| app.browse_for_games(cx))),
                    )
                    .when(has_suggestions, |row| {
                        row.child(
                            Button::new("add-selected")
                                .primary()
                                .label("Add selected")
                                .disabled(panel.selected.is_empty())
                                .on_click(cx.listener(|app, _, _, cx| app.add_selected(cx))),
                        )
                    }),
            )
            .into_any_element()
    }

    fn tile(&self, ix: usize, game: &Game, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (width, height) = (TILE_WIDTH, TILE_WIDTH * COVER_ASPECT);

        let clicked = game.clone();
        let hovered = self.hovered_tile == Some(ix);
        // Its buttons fade in over the poster when it's hovered, and out after.
        let reveal = Presence::new(ElementId::Name(format!("actions-{}", game.id).into()), hovered)
            .transition(motion(cx, hovered))
            .sample(window, cx);
        let show_size = matches!(self.settings.game_sort, GameSort::Largest | GameSort::Smallest);
        let actions = reveal
            .should_render()
            .then(|| self.poster_actions(game, (width, height), window, cx).opacity(reveal.progress));

        // Hovered, the poster springs up a little, with a deeper shadow. Its
        // place in the grid stays the same.
        let lift = spring(
            ElementId::Name(format!("lift-{}", game.id).into()),
            if hovered { HOVER_LIFT } else { 0. },
            lift_spring(cx),
            window,
            cx,
        );
        // As the window opens, the tiles fade in and rise into place, one
        // after the other.
        let entrance = self.entrance_progress(ix, game, window, cx);
        let rise = f32::from(cx.theme().motion_tokens().distance_medium.to_pixels(window.rem_size()));
        // The update badge pops in when it first shows.
        let badge = self.update_status.get(&game.id).filter(|s| s.is_busy() && self.is_pinned(game)).map(|status| {
            let pop = spring_from(
                ElementId::Name(format!("badge-pop-{}", game.id).into()),
                BADGE_POP_FROM,
                1.,
                pop_spring(cx),
                window,
                cx,
            );
            status_badge(&game.id, status, CORNER_BADGE * pop, cx.theme().mode.is_dark(), cx.reduce_motion())
        });
        let theme = cx.theme();
        let poster = div().absolute().top_0().left_0().size_full().rounded(px(TILE_RADIUS)).bg(theme.muted).child(
            if self.art_pending.contains(&game.id) && !matches!(game.art, Some(Art::Cover(_))) {
                // Still looking for its poster: a spinner, not a stand-in.
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().large().color(theme.muted_foreground))
                    .into_any_element()
            } else {
                artwork(game, width, &self.backdrops)
            },
        );

        // The full name shows on hover only when it's cut short.
        // How far a hovered, cut-short name slides to show its end.
        let overflow = (hovered && !cx.reduce_motion())
            .then(|| text_width(&game.name, window, cx) - width)
            .filter(|o| *o > 0.)
            .map(|o| o + MARQUEE_END_ROOM);
        let dragged = DraggedGame {
            id: game.id.clone(),
            game: game.clone(),
            backdrops: match &game.art {
                Some(Art::Icon(file) | Art::Cover(file)) => {
                    self.backdrops.get(file).map(|b| (file.clone(), b.clone())).into_iter().collect()
                }
                _ => HashMap::new(),
            },
            width,
            cursor_offset: Rc::default(),
        };
        let tile = div()
            .id(ElementId::Name(format!("game-{}", game.id).into()))
            .on_drag(dragged, |dragged, cursor_offset, _, cx| {
                dragged.cursor_offset.set(cursor_offset);
                cx.new(|_| dragged.clone())
            })
            .relative()
            .when_some(entrance, |tile, shown| tile.opacity(shown).top(px(rise * (1. - shown))))
            .w(px(width))
            .on_hover({
                let id = game.id.clone();
                cx.listener(move |app, hovered: &bool, _, cx| {
                    if *hovered {
                        app.hovered_tile = Some(ix);
                    } else if app.hovered_tile == Some(ix) {
                        app.hovered_tile = None;
                    }
                    // Moving away cancels a half-done remove, and ends a
                    // press on its buttons.
                    if !*hovered && app.confirm_remove.as_deref() == Some(id.as_str()) {
                        app.confirm_remove = None;
                    }
                    if !*hovered {
                        app.pressed_button = None;
                    }
                    cx.notify();
                })
            })
            // A double-click anywhere on the tile plays, as well as the Play button.
            .on_click(cx.listener(move |app, event: &ClickEvent, window, cx| {
                // The press on a poster button already acted.
                if app.action_pressed.take().is_some_and(|at| at.elapsed() < BUTTON_PRESS_WINDOW) {
                    return;
                }
                if event.click_count() >= 2 {
                    app.play(&clicked, window, cx);
                }
            }))
            .child(
                div()
                    .relative()
                    .top(px(-lift))
                    .w(px(width))
                    .h(px(height))
                    .overflow_hidden()
                    .rounded(px(TILE_RADIUS))
                    .bg(theme.muted)
                    .when(lift > 0., |poster| poster.shadow(poster_shadow(lift / HOVER_LIFT)))
                    .child(poster)
                    .when(show_size || reveal.should_render(), |poster| {
                        let opacity = if show_size { 1. } else { reveal.progress };
                        poster.children(self.poster_size(game, theme.mode.is_dark()).map(|pill| pill.opacity(opacity)))
                    }),
            )
            // A pinned game's pin, while not hovered (hovered, the pin button shows).
            .when(!hovered && self.is_pinned(game), |tile| {
                let dark = cx.theme().mode.is_dark();
                tile.child(div().absolute().top(px(PIN_INSET - lift)).right(px(PIN_INSET)).child(pin_badge(dark)))
            })
            // The buttons sit over the poster. Not deferred: the library
            // clips them as it clips the poster (they must not show over
            // the Pinned bar when the poster scrolls under it).
            .children(
                actions
                    .map(|actions| div().absolute().top(px(-lift)).left_0().w(px(width)).h(px(height)).child(actions)),
            )
            // How a pinned game's update is going, top left. Above the
            // buttons (painted after them), so it shows while hovered too.
            .children(badge.map(|badge| {
                div().absolute().top(px(PIN_INSET - lift)).left(px(PIN_INSET)).child(glass_slot(CORNER_BADGE, badge))
            }))
            .child({
                // One line, cut short with "…"; while hovered, a name that's cut
                // short slides along to show the rest, and back.
                let line = div().h(px(NAME_LINE_HEIGHT)).mt_2().text_sm().font_medium().overflow_hidden();
                match overflow {
                    Some(overflow) => line.child(div().whitespace_nowrap().child(game.name.clone()).with_animation(
                        ElementId::Name(format!("marquee-{}", game.id).into()),
                        marquee(overflow),
                        move |text, t| text.ml(px(-overflow * marquee_offset(t))),
                    )),
                    None => line.child(div().w_full().text_center().truncate().child(game.name.clone())),
                }
            })
            .h(px(height + LABEL_HEIGHT));
        // A pin or an unpin moves the tile from its old place to its new one.
        let shifted = self.shifted(game.id.clone(), tile);
        if self.flight.as_ref() == Some(&game.id) {
            // The game pinned or unpinned flies above everything else (and
            // out of the bar or the library that clips it) to its new place.
            div().w(px(width)).h(px(height + LABEL_HEIGHT)).child(deferred(shifted).with_priority(2)).into_any_element()
        } else {
            shifted.into_any_element()
        }
    }

    /// `child`, which moves from its old place to its new one when a pin or
    /// an unpin moves it. `id` names it among everything that moves.
    fn shifted(&self, id: String, child: impl IntoElement) -> Shift {
        Shift {
            id,
            places: self.tile_places.clone(),
            moves: self.moves,
            frame: self.frame,
            left: self.move_left,
            child: child.into_any_element(),
        }
    }

    /// How far into the window's opening entrance a tile is (0 to 1), or
    /// None after the entrance. Only the first tiles wait in turn, so the
    /// entrance stays short.
    fn entrance_progress(&self, ix: usize, game: &Game, window: &mut Window, cx: &mut Context<Self>) -> Option<f32> {
        let (number, started) = self.entrance;
        let tokens = cx.theme().motion_tokens();
        let stagger = Stagger::new(tokens.duration_fast / 4, StaggerOrigin::First);
        let count = self.games.len().min(ENTRANCE_STAGGERED);
        let length = stagger.delay(count, count) + tokens.duration_slow + ENTRANCE_ROOM;
        if started.elapsed() > length {
            return None;
        }
        let transition = Transition::new(tokens.duration_slow)
            .easing(tokens.easing_enter.clone())
            .delay(stagger.delay(ix.min(count), count));
        let id = ElementId::Name(format!("enter-{number}-{}", game.id).into());
        Some(Presence::new(id, true).transition(transition).sample(window, cx).progress)
    }

    /// Advances a pin's or an unpin's move by one frame, and keeps how much
    /// of it is left (1 at the start, 0 at the end). The kit's spring times
    /// it, with a slight overshoot at the end.
    fn advance_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame += 1;
        if self.flight.is_none() {
            self.move_left = 0.;
            return;
        }
        let id = ElementId::NamedInteger("tile-move".into(), u64::from(self.moves));
        let left = spring_from(id, MOVE_SCALE, 0., flight_spring(cx), window, cx) / MOVE_SCALE;
        if left == 0. {
            self.flight = None;
        }
        self.move_left = left;
    }
}

/// The theme's default motion for something that appears (`entering`) or
/// goes. The kit skips it when Windows' animation effects are off.
fn motion(cx: &App, entering: bool) -> Transition {
    let tokens = cx.theme().motion_tokens();
    let easing = if entering { tokens.easing_enter.clone() } else { tokens.easing_exit.clone() };
    Transition::new(tokens.duration_fast).easing(easing)
}

/// A game being dragged (onto the Pinned section). Its poster and its name
/// follow the pointer, lifted as a hovered poster is.
#[derive(Clone)]
struct DraggedGame {
    id: String,
    game: Game,
    /// The game's backdrop, if it has one (by its icon), for `artwork`.
    backdrops: HashMap<PathBuf, PathBuf>,
    /// The tile's width.
    width: f32,
    /// Where the pointer is on the tile, set when the drag starts. Shared,
    /// because the drop gets the value from before the drag started.
    cursor_offset: Rc<std::cell::Cell<Point<Pixels>>>,
}

impl Render for DraggedGame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (width, height) = (self.width, self.width * COVER_ASPECT);
        v_flex()
            .w(px(width))
            .items_center()
            .text_color(theme.foreground)
            .child(
                div()
                    .relative()
                    .top(px(-HOVER_LIFT))
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(TILE_RADIUS))
                    .overflow_hidden()
                    .bg(theme.muted)
                    .shadow(poster_shadow(DRAG_SHADOW))
                    .child(artwork(&self.game, width, &self.backdrops)),
            )
            .child(
                div()
                    .mt_2()
                    .max_w(px(width))
                    .px_3()
                    .py(px(2.))
                    .rounded_full()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_sm()
                    .font_medium()
                    .truncate()
                    .child(self.game.name.clone()),
            )
    }
}

/// Room around the Pinned row's posters for a hovered poster's lift and
/// shadow (which spreads 20 px to the sides, see `poster_shadow`). The same
/// as the window's side margin, so the row can take all of it.
const PINNED_ROW_ROOM: f32 = GRID_MARGIN_X;

/// The full Pinned bar, including the heading and space around the row.
fn expanded_bar_height() -> f32 {
    GRID_PADDING
        + HEADING_HEIGHT
        + PINNED_NOTE_HEIGHT
        + GRID_GAP
        + TILE_WIDTH * COVER_ASPECT
        + LABEL_HEIGHT
        + GRID_GAP
        + 1.
}

/// The collapsed Pinned bar: its height, its posters' width and the space
/// between them, and their corners.
const PINNED_STRIP_HEIGHT: f32 = 132.;
const PINNED_STRIP_POSTER: f32 = 72.;
const PINNED_STRIP_GAP: f32 = 8.;
const STRIP_RADIUS: f32 = 6.;

/// How far a hovered poster rises (px).
const HOVER_LIFT: f32 = 6.;
/// How deep a dragged poster's shadow is, where a hovered poster's is 1.
const DRAG_SHADOW: f32 = 1.6;
/// A poster button's size when hovered and when pressed, where resting is 1.
const BUTTON_HOVERED_SCALE: f32 = 1.08;
const BUTTON_PRESSED_SCALE: f32 = 0.92;
/// The update badge's size as it starts to pop in, where its full size is 1.
const BADGE_POP_FROM: f32 = 0.4;
/// The tiles that come in one after the other as the window opens (the rest
/// come in with the last of them), and time to spare after the entrance.
const ENTRANCE_STAGGERED: usize = 24;
const ENTRANCE_ROOM: std::time::Duration = std::time::Duration::from_millis(300);
/// A move's spring runs from this value to 0, so that the spring's settling
/// tolerance (in the value's units) is a small part of the way.
const MOVE_SCALE: f32 = 1000.;

/// A hovered poster's shadow: `depth` 0 is none, 1 is a hovered poster's.
fn poster_shadow(depth: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui_kit::black().opacity(0.3 * depth.min(1.)),
        offset: point(px(0.), px(4. + 6. * depth)),
        blur_radius: px(8. + 12. * depth),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// The springs, from the theme's motion tokens. The kit holds each at its
/// target when Windows' animation effects are off.
///
/// A pin's or an unpin's move: the theme's move spring, with a slight overshoot.
fn flight_spring(cx: &App) -> Spring {
    cx.theme().motion_tokens().spring_move.with_damping(0.72)
}

/// A hovered poster's lift: the theme's control spring, with a little bounce.
fn lift_spring(cx: &App) -> Spring {
    cx.theme().motion_tokens().spring_control.with_damping(0.6).with_epsilon(0.05)
}

/// A poster button's size: the theme's control spring, springy.
fn button_spring(cx: &App) -> Spring {
    cx.theme().motion_tokens().spring_control.with_damping(0.5).with_epsilon(0.05)
}

/// The update badge's pop: the theme's control spring, with a bounce.
fn pop_spring(cx: &App) -> Spring {
    cx.theme().motion_tokens().spring_control.with_damping(0.45).with_epsilon(0.005)
}

/// The kit's spring toward `to`, but the first time it sees `id` it starts at
/// `from` (the kit's own spring starts at rest on its first target). Call it
/// each frame while the value shows: after a frame without it, it starts again.
fn spring_from(id: ElementId, from: f32, to: f32, policy: Spring, window: &mut Window, cx: &mut App) -> f32 {
    let started = window.use_keyed_state(ElementId::from((id.clone(), "started")), cx, |_, _| false);
    if !*started.read(cx) {
        started.update(cx, |started, _| *started = true);
        spring((id.clone(), "value"), from, policy, window, cx);
    }
    spring((id, "value"), to, policy, window, cx)
}

/// Each tile's place on screen in the last frame.
#[derive(Default)]
struct TilePlaces {
    tiles: HashMap<String, TilePlace>,
    /// A game just dropped on the Pinned bar, and where its tile was under
    /// the pointer (window position): it flies from there.
    dropped: Option<(String, Point<Pixels>)>,
}

struct TilePlace {
    /// Its place in the layout (window position).
    origin: Point<Pixels>,
    /// Where its move started, from its place in the layout.
    offset: Point<Pixels>,
    /// The move it is in, and how much of it was left.
    moves: u32,
    left: f32,
    /// The frame it was last drawn in.
    frame: u64,
}

/// A tile that goes from its old place on screen to its new one when a pin
/// or an unpin moves it. It shows at its place in the layout plus the part
/// of the way that is left (`left`, 1 to 0). Only its painted place moves;
/// the layout does not.
struct Shift {
    id: String,
    places: Rc<RefCell<TilePlaces>>,
    /// The move now (see `MulchApp::moves`), the frame, and how much of the move is left.
    moves: u32,
    frame: u64,
    left: f32,
    child: AnyElement,
}

impl Shift {
    /// How far from its place in the layout (`origin`) to paint the tile now.
    fn offset(&self, origin: Point<Pixels>) -> Point<Pixels> {
        let mut places = self.places.borrow_mut();
        let dropped = places.dropped.take_if(|(id, _)| *id == self.id).map(|(_, from)| from);
        let place = places.tiles.entry(self.id.clone()).or_insert(TilePlace {
            origin,
            offset: Point::default(),
            moves: self.moves,
            left: 0.,
            frame: self.frame,
        });
        if place.moves != self.moves {
            // A new move: start from where it showed in the last frame (or
            // where it was dropped). A tile not drawn in the last frame has
            // no old place, and is at once at its new one.
            let (x, y) = (f32::from(place.offset.x) * place.left, f32::from(place.offset.y) * place.left);
            let shown = place.origin + point(px(x), px(y));
            let from = dropped.or((place.frame + 1 == self.frame).then_some(shown));
            place.offset = from.map_or(Point::default(), |from| from - origin);
            place.moves = self.moves;
        }
        place.origin = origin;
        place.left = self.left;
        place.frame = self.frame;
        point(px(f32::from(place.offset.x) * self.left), px(f32::from(place.offset.y) * self.left))
    }
}

impl IntoElement for Shift {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Shift {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let offset = self.offset(bounds.origin);
        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// A click on a tile this soon after one of its buttons was pressed belongs to the button.
const BUTTON_PRESS_WINDOW: std::time::Duration = std::time::Duration::from_millis(800);

/// Corner rounding for posters, panels and cards.
const TILE_RADIUS: f32 = 8.;

/// A game name's line under its tile (text_sm).
const NAME_LINE_HEIGHT: f32 = 20.;
/// How fast a cut-short name slides (px per second), and how long it rests at each end.
const MARQUEE_SPEED: f32 = 45.;
const MARQUEE_REST: f32 = 0.9;
/// Slack at the end of a slide, so the last letter isn't clipped.
const MARQUEE_END_ROOM: f32 = 4.;

/// One round of a sliding name: rest, slide to the end, rest, slide back.
fn marquee(overflow: f32) -> Animation {
    let slide = (overflow / MARQUEE_SPEED).max(0.6);
    Animation::new(std::time::Duration::from_secs_f32(2. * (slide + MARQUEE_REST))).repeat()
}

/// How far along a sliding name is (0 start, 1 end) at `t` through a round.
fn marquee_offset(t: f32) -> f32 {
    let ease = |x: f32| x * x * (3. - 2. * x);
    match t {
        t if t < 0.2 => 0.,
        t if t < 0.5 => ease((t - 0.2) / 0.3),
        t if t < 0.7 => 1.,
        t => 1. - ease((t - 0.7) / 0.3),
    }
}
/// The height of the note under the "Pinned" heading.
const PINNED_NOTE_HEIGHT: f32 = 20.;
/// Under the "Pinned" heading: what pinning does.
const PINNED_NOTE: &str = "MulchLauncher prioritises updates for these games";

/// How much of a tile's width an icon (rather than cover art) takes up.
const ICON_SHARE: f32 = 0.6;
/// Glass buttons over a hovered poster: sizes.
const GLASS_PLAY_BUTTON: f32 = 96.;
/// The button below Play: always two thirds its size.
const GLASS_BUTTON: f32 = GLASS_PLAY_BUTTON * 2. / 3.;
/// Space above and below the grid.
const GRID_PADDING: f32 = 20.;
/// Least space either side of the grid (the window snaps to widths where it's exactly this).
const GRID_MARGIN_X: f32 = 24.;
/// The window is never narrower than this.
const MIN_WINDOW_WIDTH: f32 = 480.;
/// Shortest the window can be.
const MIN_WINDOW_HEIGHT: f32 = 360.;
/// Minimise, maximise and close, on the right of the title bar, less its left padding.
const WINDOW_CONTROLS_WIDTH: f32 = 3. * 34. - 12.;

/// The app's own touches on the theme: the title bar shows the window's background.
fn finish_theme(cx: &mut App) {
    Theme::global_mut(cx).colors.title_bar = gpui_kit::transparent_black();
}

/// color at exactly lpha (gpui's opacity multiplies the existing alpha instead).
fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

/// Light or dark: as chosen, or following Windows.
fn theme_mode(choice: ThemeChoice, windows: WindowAppearance) -> ThemeMode {
    match choice {
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
        ThemeChoice::System => match windows {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        },
    }
}

/// Where the window opens: where the user last put it, if that place is
/// still on a display. Else the default place.
fn initial_window_bounds(saved: Option<WindowPlace>, cx: &App) -> WindowBounds {
    if let Some(place) = saved.filter(|p| p.width > 0. && p.height > 0.) {
        let bounds = Bounds::new(point(px(place.x), px(place.y)), size(px(place.width), px(place.height)));
        // The top of the window (its title bar) must be on a display, so the
        // user can drag it.
        let grip = point(px(place.x + place.width / 2.), px(place.y + 16.));
        if cx.displays().iter().any(|d| d.bounds().contains(&grip)) {
            return if place.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) };
        }
    }
    WindowBounds::Windowed(default_window_bounds(cx))
}

/// The default place: wide enough for 4 games across, three quarters of the
/// height of the main display's work area (without the taskbar), centred.
/// Smaller if the work area is.
fn default_window_bounds(cx: &App) -> Bounds<Pixels> {
    const COLUMNS: usize = 4;
    /// Share of the work area's height that the window takes.
    const HEIGHT_SHARE: f32 = 0.75;
    let width = GRID_MARGIN_X * 2. + grid_width(COLUMNS, TILE_WIDTH);
    let Some(work) = cx.primary_display().map(|d| d.visible_bounds()) else {
        return Bounds::centered(None, size(px(width), px(900.)), cx);
    };
    let (work_x, work_y) = (f32::from(work.origin.x), f32::from(work.origin.y));
    let (work_width, work_height) = (f32::from(work.size.width), f32::from(work.size.height));
    let width = width.min(work_width).max(MIN_WINDOW_WIDTH);
    let height = (work_height * HEIGHT_SHARE).max(MIN_WINDOW_HEIGHT).min(work_height);
    Bounds::new(
        point(px(work_x + (work_width - width) / 2.), px(work_y + (work_height - height) / 2.)),
        size(px(width), px(height)),
    )
}

/// The window's place and size now (its normal size when maximised). None
/// when it is full screen.
fn window_place(window: &Window) -> Option<WindowPlace> {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) => (bounds, true),
        WindowBounds::Fullscreen(_) => return None,
    };
    Some(WindowPlace {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
        maximized,
    })
}

/// Two places within a pixel or two of each other (rounding to device pixels).
fn same_place(a: WindowPlace, b: WindowPlace) -> bool {
    let near = |x: f32, y: f32| (x - y).abs() <= 2.;
    a.maximized == b.maximized && near(a.x, b.x) && near(a.y, b.y) && near(a.width, b.width) && near(a.height, b.height)
}

/// Cover art fills as much of the tile as it can without cropping. Icons (already trimmed of transparent padding)
/// sit centred at a fixed share of the tile, so they all look the same size,
/// over a backdrop made from their colours once it's ready.
/// No words inside the tile: the name is always shown underneath.
fn artwork(game: &Game, width: f32, backdrops: &HashMap<PathBuf, PathBuf>) -> AnyElement {
    match &game.art {
        // Fills the tile: scaled evenly until it covers it, trimming what spills
        // over; never stretched.
        Some(Art::Cover(path)) => {
            // The 2:3 crop when the poster isn't 2:3 (see `art::cover_2x3`).
            let path = backdrops.get(path).unwrap_or(path);
            img(path.clone()).size_full().rounded(px(TILE_RADIUS)).object_fit(ObjectFit::Cover).into_any_element()
        }
        Some(Art::Icon(path)) => div()
            .size_full()
            .rounded(px(TILE_RADIUS))
            .overflow_hidden()
            .when_some(backdrops.get(path), |tile, backdrop| {
                tile.child(
                    img(backdrop.clone())
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(TILE_RADIUS))
                        .object_fit(ObjectFit::Cover),
                )
            })
            .flex()
            .items_center()
            .justify_center()
            .child(img(path.clone()).size(px(width * ICON_SHARE)).object_fit(ObjectFit::Contain))
            .into_any_element(),
        None => div().size_full().into_any_element(),
    }
}

/// A toolbar button's icon size.
const BAR_ICON: f32 = 20.;

/// The icon (or initials) for a launcher button.
fn launcher_glyph(name: &str, icon: Option<PathBuf>, muted: Hsla) -> AnyElement {
    match icon {
        Some(path) => img(path).size(px(LAUNCHER_ICON)).object_fit(ObjectFit::Contain).into_any_element(),
        None => div()
            .text_xs()
            .font_semibold()
            .text_color(muted)
            .child(name.chars().take(2).collect::<String>().to_uppercase())
            .into_any_element(),
    }
}
/// A launcher button's size, and its icon's.
const LAUNCHER_SIZE: f32 = 36.;
/// Space between launcher icons.
const LAUNCHER_GAP: f32 = 4.;
const LAUNCHER_ICON: f32 = 26.;
/// Height of each toolbar.
const TOOLBAR_HEIGHT: f32 = 48.;

/// Tooltips show after this long (the UI kit's buttons wait half a second).
const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

/// How often to look for clicks on the tray icon.
const TRAY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);

/// The window's native handle.
fn native_window(window: &Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Hides the window (the app keeps running in the tray).
fn hide_window(hwnd: Option<isize>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = ShowWindow(HWND(hwnd as _), SW_HIDE);
        }
    }
}

/// Shows the window again (as it was, if it was minimised) and brings it to
/// the front. True if the window was hidden.
fn show_window(hwnd: Option<isize>) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    let Some(hwnd) = hwnd else { return false };
    let hwnd = HWND(hwnd as _);
    unsafe {
        let hidden = !IsWindowVisible(hwnd).as_bool();
        let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(hwnd);
        hidden
    }
}

/// A plain Windows message box (for when the window may be hidden).
fn message_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    use windows::core::HSTRING;
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONINFORMATION);
    }
}

/// Width of a line of text_sm, medium-weight text.
fn text_width(text: &str, window: &Window, cx: &App) -> f32 {
    let font = Font { weight: FontWeight::MEDIUM, ..font(cx.theme().font_family.clone()) };
    let run = TextRun {
        len: text.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = rems(0.875).to_pixels(window.rem_size());
    f32::from(window.text_system().shape_line(SharedString::from(text.to_string()), font_size, &[run], None).width)
}

/// A round button over a poster, in the theme's style: white with a dark icon
/// in light mode, charcoal with a white icon in dark mode. `danger` makes it
/// red (a remove waiting to be confirmed). Solid, and it changes colour the
/// instant it's hovered or pressed: nothing animates.
fn glass_button(id: impl Into<ElementId>, content: AnyElement, size: f32, danger: bool, dark: bool) -> Stateful<Div> {
    let shade = |l: f32| gpui_kit::hsla(240. / 360., 0.06, l, 1.);
    let (fill, hover, pressed, ink, edge) = if danger {
        let alarm = |l: f32| gpui_kit::hsla(0., 0.72, l, 1.);
        (alarm(0.5), alarm(0.44), alarm(0.38), gpui_kit::white(), alarm(0.6))
    } else if dark {
        (shade(0.16), shade(0.24), shade(0.3), gpui_kit::white(), shade(0.36))
    } else {
        (gpui_kit::white(), shade(0.93), shade(0.86), shade(0.15), shade(0.85))
    };
    div()
        .id(id)
        .size(px(size))
        // Grown on hover, it is wider than its slot: never shrink it to fit,
        // so it grows evenly from its centre.
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(edge)
        .shadow(vec![BoxShadow {
            color: gpui_kit::black().opacity(0.35),
            offset: point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        }])
        .text_color(ink)
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(pressed))
        .child(content)
}

/// A small label in the glass buttons' style: a game's size under its buttons.
fn size_pill(text: String, dark: bool) -> Div {
    let shade = |l: f32| gpui_kit::hsla(240. / 360., 0.06, l, 1.);
    let (fill, ink, edge) = if dark {
        (shade(0.16), gpui_kit::white(), shade(0.36))
    } else {
        (gpui_kit::white(), shade(0.15), shade(0.85))
    };
    div()
        .h(px(PIN_BUTTON))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(edge)
        .shadow(vec![BoxShadow {
            color: gpui_kit::black().opacity(0.35),
            offset: point(px(0.), px(2.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
            inset: false,
        }])
        .text_xs()
        .font_medium()
        .text_color(ink)
        .child(text)
}

/// A pinned game's mark in the top right corner, in the size pill's style.
/// A small round badge for a pinned game's update: a pulsing download arrow
/// while an update waits, a spinner (or the percent) while it updates, a
/// clock while it waits for the game to close. The tooltip says it in full.
fn status_badge(game_id: &str, status: &Status, size: f32, dark: bool, still: bool) -> Stateful<Div> {
    let (fill, ink, edge) = badge_colors(dark);
    let icon =
        |path: &'static str| Icon::empty().path(path).size(px(fitted(CORNER_BADGE, ICON_FILL))).into_any_element();
    let content = match status {
        Status::Updating(Some(percent)) => {
            div().text_size(px(10.)).font_bold().child(format!("{percent}")).into_any_element()
        }
        Status::Updating(None) => Spinner::new().xsmall().color(ink).into_any_element(),
        Status::WaitingForGame => icon("mulch/clock.svg"),
        // No pulse when Windows' animations are off.
        _ if still => icon("mulch/download.svg"),
        _ => div()
            .child(icon("mulch/download.svg"))
            .with_animation(
                ElementId::Name(format!("update-waiting-{game_id}").into()),
                Animation::new(std::time::Duration::from_secs(2)).repeat().with_easing(pulsating_between(0.35, 1.)),
                |badge, delta| badge.opacity(delta),
            )
            .into_any_element(),
    };
    let badge = div()
        .id(ElementId::Name(format!("update-status-{game_id}").into()))
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(edge)
        .text_color(ink)
        .child(content);
    with_tooltip(badge, status_lines(status))
}

/// Fill, ink and edge of the small round badges on a poster.
fn badge_colors(dark: bool) -> (Hsla, Hsla, Hsla) {
    let shade = |l: f32| gpui_kit::hsla(240. / 360., 0.06, l, 1.);
    if dark { (shade(0.16), gpui_kit::white(), shade(0.36)) } else { (gpui_kit::white(), shade(0.15), shade(0.85)) }
}

fn pin_badge(dark: bool) -> Div {
    let shade = |l: f32| gpui_kit::hsla(240. / 360., 0.06, l, 1.);
    let (fill, ink, edge) = if dark {
        (shade(0.16), gpui_kit::white(), shade(0.36))
    } else {
        (gpui_kit::white(), shade(0.15), shade(0.85))
    };
    div()
        .size(px(CORNER_BADGE))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(edge)
        .text_color(ink)
        .child(Icon::empty().path("mulch/pin-filled.svg").size(px(fitted(CORNER_BADGE, ICON_FILL))))
}
/// The size of the pin (button while hovered, mark otherwise) and of the
/// update badge, one size so nothing jumps on hover; and their distance
/// from the poster's corners.
const CORNER_BADGE: f32 = 28.;
const PIN_BUTTON: f32 = CORNER_BADGE;
const PIN_INSET: f32 = 8.;

/// An icon's size in a round button: `fill` of the button, in whole pixels,
/// and odd or even as the button is, so the icon sits exactly in the centre
/// (not half a pixel off).
fn fitted(button: f32, fill: f32) -> f32 {
    let (button, icon) = (button.round(), (button * fill).round());
    if (button - icon) % 2. == 0. { icon } else { icon - 1. }
}

/// A button's slot (only the button itself takes the mouse).
fn glass_slot(size: f32, button: impl IntoElement) -> Div {
    div().size(px(size)).flex().items_center().justify_center().child(button)
}
/// An icon sized for a glass button.
fn icon_content(icon: IconName, size: f32) -> AnyElement {
    Icon::new(icon).size(px(fitted(size, ICON_FILL))).into_any_element()
}

/// A launcher button's size when a game has several, side by side.
const GLASS_SMALL_BUTTON: f32 = GLASS_BUTTON * 0.72;
/// How much of a glass button its icon fills, and a launcher glyph (tight-cropped, so a touch less).
const ICON_FILL: f32 = 0.54;
const GLYPH_FILL: f32 = 0.5;

/// Glyph ink: white on dark glass, near-black on light glass (as the buttons' icons).
const GLYPH_ON_DARK: [u8; 3] = [255, 255, 255];
const GLYPH_ON_LIGHT: [u8; 3] = [40, 40, 40];

/// Adds a quick tooltip (after `TOOLTIP_DELAY`).
/// An update status for a tooltip: one line for each of its sentences.
fn status_lines(status: &Status) -> String {
    status.label().replace(". ", "\n")
}

fn with_tooltip(element: Stateful<Div>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    element.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx)).tooltip_show_delay(TOOLTIP_DELAY)
}

/// Shared surface for toolbar panels and game prompts.
fn popup_card(width: Pixels, cx: &App) -> Div {
    v_flex()
        .w(width)
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .shadow_lg()
}

/// Where the library is kept between runs, so it shows the moment the app opens.
fn library_file() -> Option<PathBuf> {
    Some(mulch_core::paths::data_dir()?.join("library.json"))
}

/// The library as last seen, if it was saved.
fn load_library() -> Option<Vec<Game>> {
    let text = std::fs::read_to_string(library_file()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// Saves the library (with its art), off the UI thread.
fn save_library(games: Vec<Game>) {
    std::thread::spawn(move || {
        let Some(path) = library_file() else { return };
        if let (Some(dir), Ok(text)) = (path.parent(), serde_json::to_string(&games)) {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(path, text);
        }
    });
}

/// Centre Settings with a little of the library visible around it.
const SETTINGS_WIDTH_SHARE: f32 = 0.90;
const SETTINGS_HEIGHT_SHARE: f32 = 0.85;
/// Space on each side of a settings control, so that its keyboard focus ring
/// isn't cut off by the page's edges.
const FOCUS_RING_SPACE: f32 = 4.;

/// The pages of the settings panel. Each field reads and changes the app's
/// settings through `app`.
fn settings_pages(app: WeakEntity<MulchApp>, startup_error: Option<&str>) -> Vec<setting::SettingPage> {
    use setting::{SettingField, SettingGroup, SettingItem, SettingPage};
    fn read(app: &WeakEntity<MulchApp>, cx: &App, f: fn(&MulchApp) -> bool) -> bool {
        app.upgrade().is_some_and(|e| f(e.read(cx)))
    }
    let (a, b, c) = (app.clone(), app.clone(), app.clone());
    let start = SettingItem::new(
        "Start with Windows",
        SettingField::switch(
            move |cx| read(&a, cx, |app| app.starts_with_windows),
            move |on, cx| {
                b.update(cx, |app, cx| {
                    app.set_start_with_windows(on);
                    cx.notify();
                })
                .ok();
            },
        )
        .mx(px(FOCUS_RING_SPACE)),
    )
    .description(startup_error.unwrap_or("Keeps pinned games up to date from the tray after you sign in").to_owned());
    let (d, e) = (app.clone(), app.clone());
    let awake = SettingItem::new(
        "Keep the PC awake",
        SettingField::switch(
            move |cx| read(&d, cx, |app| !app.settings.allow_sleep),
            move |on, cx| {
                e.update(cx, |app, cx| {
                    app.settings.allow_sleep = !on;
                    app.settings.save();
                    background::set_keep_awake(on);
                    cx.notify();
                })
                .ok();
            },
        )
        .mx(px(FOCUS_RING_SPACE)),
    )
    .description("The PC stays awake so pinned games keep updating, but the screen can still turn off");
    let apps = toolbar::page(app.clone());
    let theme = SettingItem::new(
        "Theme",
        SettingField::dropdown(
            vec![
                ("system".into(), "Same as Windows".into()),
                ("light".into(), "Light".into()),
                ("dark".into(), "Dark".into()),
            ],
            move |cx| {
                let choice = c.upgrade().map(|e| e.read(cx).settings.theme).unwrap_or_default();
                match choice {
                    ThemeChoice::System => "system",
                    ThemeChoice::Light => "light",
                    ThemeChoice::Dark => "dark",
                }
                .into()
            },
            move |value, cx| {
                let choice = match value.as_ref() {
                    "light" => ThemeChoice::Light,
                    "dark" => ThemeChoice::Dark,
                    _ => ThemeChoice::System,
                };
                app.update(cx, |app, cx| app.set_theme(choice, cx)).ok();
            },
        )
        .mx(px(FOCUS_RING_SPACE)),
    );
    let version = SettingItem::new(
        "Version",
        SettingField::render(|_, _, _| {
            Button::new("check-for-updates").outline().label("Check for updates").on_click(|_, _, _| {
                // The Store page shows an Update button when there is a newer version.
                std::thread::spawn(|| {
                    let _ = mulch_launcher::launch::open_link(STORE_PAGE);
                });
            })
        })
        .mx(px(FOCUS_RING_SPACE)),
    )
    .description(format!("MulchLauncher {}", env!("CARGO_PKG_VERSION")));
    vec![
        SettingPage::new("General").group(SettingGroup::new().item(start).item(awake).item(version)),
        SettingPage::new("Appearance").group(SettingGroup::new().item(theme)),
        apps,
    ]
}

/// The launcher's name, as said in a sentence ("Show in the Xbox app").
fn launcher_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Xbox => "the Xbox app",
        Platform::Gog => "GOG Galaxy",
        other => other.label(),
    }
}

enum Popup {
    Settings { startup_error: Option<String> },
    Add(AddPanel),
    Uninstall { origin: Point<Pixels>, game: String, action: Action },
    Restart { origin: Point<Pixels>, game: String, launcher: &'static str, platform: Platform },
    Error { origin: Point<Pixels>, message: String },
}

impl MulchApp {
    fn panel_header(&self, title: &'static str, cx: &mut Context<Self>) -> Div {
        h_flex().justify_between().child(div().font_semibold().child(title)).child(
            Button::new("panel-close").ghost().icon(IconName::Close).on_click(cx.listener(|app, _, _, cx| {
                app.close_popup(cx);
            })),
        )
    }

    fn popup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.popups.front()?;
        let focus = self
            .popup_focus
            .get_or_insert_with(|| {
                let focus = cx.focus_handle();
                let target = focus.clone();
                window.defer(cx, move |window, cx| target.focus(window, cx));
                focus
            })
            .clone();
        let size = window.viewport_size();
        let below_controls = TITLE_BAR_HEIGHT + px(TOOLBAR_HEIGHT + 6.);
        let (anchor, position, content) = match popup {
            Popup::Add(panel) => {
                (Anchor::TopRight, point(panel.anchor_x, below_controls), self.add_panel(panel, window, cx))
            }
            Popup::Settings { startup_error } => {
                let sidebar = StyleRefinement::default().bg(cx.theme().popover);
                let width = size.width * SETTINGS_WIDTH_SHARE;
                let height = (size.height * SETTINGS_HEIGHT_SHARE).min(size.height - px(72.));
                let card = popup_card(width, cx).h(height).child(self.panel_header("Settings", cx)).child(
                    div().flex_1().min_h_0().child(
                        setting::Settings::new("settings")
                            .sidebar_width((width * 0.24).clamp(px(120.), px(210.)))
                            .sidebar_style(&sidebar)
                            .pages(settings_pages(cx.entity().downgrade(), startup_error.as_deref())),
                    ),
                );
                (
                    Anchor::TopLeft,
                    point((size.width - width) / 2., (size.height - height) / 2.),
                    card.into_any_element(),
                )
            }
            Popup::Uninstall { origin, .. } | Popup::Restart { origin, .. } | Popup::Error { origin, .. } => {
                let (title, detail, cancel, ok) = match popup {
                    Popup::Uninstall { game, .. } => (
                        format!("Uninstall {game}?"),
                        "This removes the game and its files from this PC.".to_string(),
                        "Cancel",
                        Some(("Uninstall".to_string(), ButtonVariant::Danger)),
                    ),
                    Popup::Restart { game, launcher, .. } => (
                        format!("Restart {launcher}?"),
                        format!("Restart {launcher} to turn on automatic updates for {game}."),
                        "Later",
                        Some((format!("Restart {launcher}"), ButtonVariant::Primary)),
                    ),
                    Popup::Error { message, .. } => {
                        ("Something went wrong".to_string(), message.clone(), "Close", None)
                    }
                    _ => unreachable!(),
                };
                const WIDTH: f32 = 328.;
                let placement =
                    prompt_placement(origin.x.into(), origin.y.into(), size.width.into(), size.height.into(), WIDTH);
                let card = popup_card(px(WIDTH), cx)
                    .child(
                        v_flex()
                            .id("prompt-text")
                            .max_h(px(placement.available_height - 72.))
                            .overflow_y_scroll()
                            .gap_1()
                            .child(div().font_semibold().child(title))
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(detail)),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("dismiss").outline().label(cancel).on_click(cx.listener(
                                |app, _, _, cx| {
                                    app.close_popup(cx);
                                },
                            )))
                            .children(ok.map(|(label, variant)| {
                                Button::new("accept").with_variant(variant).label(label).on_click(cx.listener(
                                    |app, _, window, cx| match app.close_popup(cx) {
                                        Some(Popup::Uninstall { action, game, .. }) => {
                                            run_action(&action, &game, window, cx)
                                        }
                                        Some(Popup::Restart { platform, origin, .. }) => {
                                            app.restart_launcher(platform, origin, cx)
                                        }
                                        _ => {}
                                    },
                                ))
                            })),
                    );
                let anchor = if placement.above { Anchor::BottomLeft } else { Anchor::TopLeft };
                (anchor, point(px(placement.left), px(placement.edge)), card.into_any_element())
            }
        };
        let shell = div()
            .id("local-popup")
            .track_focus(&focus)
            .occlude()
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.close_popup(cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    app.close_popup(cx);
                    cx.stop_propagation();
                }
            }))
            .child(content);
        let placed = anchored().anchor(anchor).position(position).snap_to_window_with_margin(px(8.)).child(shell);
        let layer = if matches!(popup, Popup::Settings { .. }) {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui_kit::black().opacity(0.24))
                .child(placed)
                .into_any_element()
        } else {
            placed.into_any_element()
        };
        Some(deferred(layer).with_priority(4).into_any_element())
    }
}

/// Starts `action` off the UI thread. A link handler (Steam, for one) can pump
/// window messages while it works; on the UI thread that runs our own
/// callbacks again while the app is borrowed, and the app stops.
fn run_action(action: &Action, name: &str, window: &mut Window, cx: &mut Context<MulchApp>) {
    let (action, name) = (action.clone(), name.to_owned());
    let origin = window.mouse_position();
    let started = cx.background_spawn(async move { launch::run(&action) });
    cx.spawn(async move |this, cx| {
        if let Err(err) = started.await {
            this.update(cx, |app, cx| {
                app.popups.push_back(Popup::Error { origin, message: format!("Couldn't start {name}: {err}") });
                cx.notify();
            })
            .ok();
        }
    })
    .detach();
}

impl Render for MulchApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        mulch_launcher::trace::mark("render");
        self.update_window_metrics(window, cx);
        self.advance_move(window, cx);
        let viewport = window.viewport_size();
        // Pinned games sit in a bar of their own above the library (always in
        // view); the library lays out the rest.
        let query = self.search.read(cx).value().trim().to_lowercase();
        let visible: Vec<_> =
            self.games.iter().filter(|game| query.is_empty() || game.name.to_lowercase().contains(&query)).collect();
        let pinned_count = visible.iter().take_while(|game| self.is_pinned(game)).count();
        let pinned = &visible[..pinned_count];
        let across = columns(f32::from(viewport.width) - GRID_MARGIN_X * 2., TILE_WIDTH);
        let title_bar = self.title_bar(cx);
        let top_bar = self.top_bar(viewport.width, cx);
        let bottom_bar = self.bottom_bar(cx);
        let by_drive = matches!(self.settings.game_sort, GameSort::Largest | GameSort::Smallest);
        let mut tiles = visible.iter().enumerate().map(|(ix, game)| self.tile(ix, game, window, cx));
        let pinned_tiles = tiles.by_ref().take(pinned_count).collect();
        let mut rows = Vec::new();
        for group in visible[pinned_count..].chunk_by(|a, b| !by_drive || sizes::drive(a) == sizes::drive(b)) {
            if by_drive {
                let label = sizes::drive(group[0]).map_or_else(|| "Other locations".to_owned(), |d| format!("{d}:"));
                rows.push(h_flex().child(div().text_xl().font_bold().child(label)));
            }
            for row in group.chunks(across) {
                rows.push(
                    h_flex().items_start().gap(px(GRID_GAP)).justify_start().children(tiles.by_ref().take(row.len())),
                );
            }
        }
        // A game just pinned: bring it into view in the bar.
        if let Some(id) = self.scroll_to_pinned.take()
            && let Some(ix) = pinned.iter().position(|g| g.id == id)
        {
            self.pinned_scroll.scroll_to_item(ix);
        }
        // Scrolled down, the Pinned bar collapses to a strip; back at the
        // top, it opens again. It collapses only if the library still
        // scrolls with the room that frees, or it would open again at once.
        let scrolled = f32::from(self.library_scroll.offset().y) < -0.5;
        let expanded = expanded_bar_height();
        if pinned_count == 0 || !scrolled {
            self.pins_collapsed = false;
        } else if !self.pins_collapsed {
            let freed = expanded - PINNED_STRIP_HEIGHT;
            self.pins_collapsed = f32::from(self.library_scroll.max_offset().y) > freed;
        }
        if !self.pins_collapsed {
            self.strip_hovered = None;
        }
        // Between the two, the bar's height springs from one to the other,
        // and the new one fades in.
        let open = spring("pinned-bar-open", if self.pins_collapsed { 0. } else { 1. }, flight_spring(cx), window, cx);
        if !cx.has_active_drag() {
            self.dragging_shortcut = false;
        }
        let pinned_bar = if pinned_count == 0 {
            // Don't reserve any space unless a game is being dragged onto the bar.
            (cx.has_active_drag() && !self.dragging_shortcut).then(|| self.pinned_bar(pinned_tiles, cx))
        } else {
            let (content, shown) = if self.pins_collapsed {
                (self.pinned_strip(pinned, TILE_WIDTH, window, cx), 1. - open)
            } else {
                (self.pinned_bar(pinned_tiles, cx), open)
            };
            let bar = div()
                .flex_shrink_0()
                .h(px(PINNED_STRIP_HEIGHT + (expanded - PINNED_STRIP_HEIGHT) * open))
                .overflow_hidden()
                .child(div().opacity(shown.clamp(0., 1.)).child(content))
                .into_any_element();
            Some(bar)
        };
        let empty = !self.scanning && visible.is_empty();

        let popup = self.popup(window, cx);

        v_flex()
            .relative()
            .size_full()
            .children(popup)
            .child(title_bar)
            .child(top_bar)
            .children(pinned_bar)
            .child(
                div()
                    .id("library")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.library_scroll)
                    // After the library has scrolled: collapse or open the Pinned bar.
                    .on_scroll_wheel(cx.listener(|_, _: &ScrollWheelEvent, window, cx| {
                        let this = cx.entity();
                        window.on_next_frame(move |_, cx| this.update(cx, |_, cx| cx.notify()));
                    }))
                    .pt(px(GRID_PADDING))
                    .pb(px(GRID_PADDING))
                    .px(px(GRID_MARGIN_X))
                    // The grid is on the left (with equal margins at the window's
                    // snapped widths).
                    .flex()
                    .items_start()
                    .justify_start()
                    .when(empty, |this| {
                        this.child(
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(div().text_lg().child(if query.is_empty() {
                                    "No games found yet"
                                } else {
                                    "No matching games"
                                }))
                                .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                                    if query.is_empty() {
                                        "Install a game with any launcher, or use Add game manually."
                                    } else {
                                        "Try another title or clear the search."
                                    },
                                )),
                        )
                    })
                    .child(
                        v_flex().flex_shrink_0().w(px(grid_width(across, TILE_WIDTH))).gap(px(GRID_GAP)).children(rows),
                    ),
            )
            .child(bottom_bar)
    }
}
